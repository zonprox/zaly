//! Vector SVG icon registry and GPUI `AssetSource` backed by [`zaly_assets::icons`].

use std::borrow::Cow;

use gpui::{
    AnyElement, App, AssetSource, Bounds, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, IntoElement, LayoutId, Length, Pixels, SharedString, Size, Style, Styled,
    TransformationMatrix, Window, px, svg,
};

pub use zaly_assets::icons::{IconKind, icon_from_path, icon_path, svg_bytes};

/// Static asset source for all Zaly SVG icons — zero allocations, zero per-frame rehashing.
pub struct ZalyAssets;

impl AssetSource for ZalyAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(icon_from_path(path).map(|kind| Cow::Borrowed(svg_bytes(kind))))
    }

    fn list(&self, _path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// Render a vector icon at `size_px` with `color` via the static GPU sprite atlas.
pub fn icon(kind: IconKind, size_px: f32, color: Hsla) -> AnyElement {
    svg()
        .path(SharedString::new_static(icon_path(kind)))
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(color)
        .into_any_element()
}

/// Custom lightweight SVG element that reads `window.text_style().color` at paint time.
///
/// GPUI's built-in `Svg::paint` only checks its own `style.text.color` and skips painting
/// when unset; reading `window.text_style().color` in `Element::paint` ensures icons inherit
/// both base `.text_color(...)` and interactive `.hover()` / `.active()` / `.group_hover()` colors.
struct InheritedIcon {
    path: &'static str,
    size_px: f32,
}

impl Element for InheritedIcon {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let dim = Length::Definite(px(self.size_px).into());
        let style = Style {
            size: Size {
                width: dim,
                height: dim,
            },
            flex_shrink: 0.0,
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let color = window.text_style().color;
        let _ = window.paint_svg(
            bounds,
            SharedString::new_static(self.path),
            None,
            TransformationMatrix::unit(),
            color,
            cx,
        );
    }
}

/// Render a vector icon that inherits its foreground color from the enclosing element's
/// `text_color` (including `.hover()`, `.active()`, and `.group_hover()` state transitions).
pub fn icon_inherited(kind: IconKind, size_px: f32) -> AnyElement {
    InheritedIcon {
        path: icon_path(kind),
        size_px,
    }
    .into_any_element()
}
