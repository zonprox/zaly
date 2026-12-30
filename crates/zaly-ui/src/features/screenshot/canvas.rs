//! High-FPS GPUI custom canvas renderer for the 1:1 fullscreen screenshot editor:
//! background image, outside dark mask, selection border & 8 handles, unified arrow geometry,
//! callout speech bubbles, freehand/highlighter/shapes/blur/mosaic previews, and pixel loupe.

use std::sync::Arc;

use gpui::{
    Bounds, Corners, Hsla, PathBuilder, Pixels, Point, RenderImage, Size, Window, bounds, fill,
    point, px, size,
};
use zalo_domain::model::{
    AnnotationColor, AnnotationItem, CapturedMonitor, CropRect, compute_arrow_geometry,
};

use crate::design::theme::{color_from_rgb, screenshot_canvas_palette};

use super::state::SelectionDragMode;

pub(super) struct CanvasPaintSnapshot {
    pub monitor: Arc<CapturedMonitor>,
    pub bg_image: Option<Arc<RenderImage>>,
    pub crop: Option<CropRect>,
    pub annotations: Vec<AnnotationItem>,
    pub active_draft: Option<AnnotationItem>,
    pub selected_ann_idx: Option<usize>,
    pub cursor_img_px: Option<(f32, f32)>,
    pub loupe_zoom: u8,
    pub show_loupe: bool,
    pub accent: Hsla,
}

#[inline]
fn color_to_hsla(c: AnnotationColor, alpha_override: Option<f32>) -> Hsla {
    let mut h = color_from_rgb(c.rgb);
    h.a = alpha_override.unwrap_or_else(|| c.alpha_f32());
    h
}

pub(super) fn paint_screenshot_canvas(
    snap: &CanvasPaintSnapshot,
    viewport: Bounds<Pixels>,
    window: &mut Window,
) {
    let vw = f32::from(viewport.size.width).max(1.0);
    let vh = f32::from(viewport.size.height).max(1.0);
    let sx = vw / snap.monitor.width_px.max(1) as f32;
    let sy = vh / snap.monitor.height_px.max(1) as f32;
    let ox = f32::from(viewport.origin.x);
    let oy = f32::from(viewport.origin.y);

    let to_pt = |ix: f32, iy: f32| -> Point<Pixels> { point(px(ox + ix * sx), px(oy + iy * sy)) };

    // 1. Paint captured monitor 1:1 filling the viewport.
    if let Some(ref img) = snap.bg_image {
        let _ = window.paint_image(
            viewport,
            viewport,
            Corners::default(),
            Arc::clone(img),
            0,
            false,
        );
    }

    let cp = screenshot_canvas_palette();
    // 2. Paint annotations (clipped naturally to viewport; Blur/Mosaic show translucent redaction preview).
    for (idx, ann) in snap.annotations.iter().enumerate() {
        let selected = snap.selected_ann_idx == Some(idx);
        paint_annotation(ann, selected, &to_pt, sx, window);
    }
    if let Some(ref draft) = snap.active_draft {
        paint_annotation(draft, false, &to_pt, sx, window);
    }

    // 3. Paint dimmed scrim mask around the selection rectangle (or full screen before drag).
    let scrim = cp.scrim_crop;
    if let Some(crop) = snap.crop.filter(|c| c.is_valid()) {
        let lx = ox + crop.x as f32 * sx;
        let ty = oy + crop.y as f32 * sy;
        let rx = ox + crop.right() as f32 * sx;
        let by = oy + crop.bottom() as f32 * sy;
        // Top
        if ty > oy {
            window.paint_quad(fill(
                bounds(point(px(ox), px(oy)), size(px(vw), px(ty - oy))),
                scrim,
            ));
        }
        // Bottom
        if oy + vh > by {
            window.paint_quad(fill(
                bounds(point(px(ox), px(by)), size(px(vw), px((oy + vh) - by))),
                scrim,
            ));
        }
        // Left
        if lx > ox {
            window.paint_quad(fill(
                bounds(point(px(ox), px(ty)), size(px(lx - ox), px(by - ty))),
                scrim,
            ));
        }
        // Right
        if ox + vw > rx {
            window.paint_quad(fill(
                bounds(point(px(rx), px(ty)), size(px((ox + vw) - rx), px(by - ty))),
                scrim,
            ));
        }

        // Crisp 2px selection border
        let mut border = PathBuilder::stroke(px(2.0));
        border.move_to(point(px(lx), px(ty)));
        border.line_to(point(px(rx), px(ty)));
        border.line_to(point(px(rx), px(by)));
        border.line_to(point(px(lx), px(by)));
        border.close();
        if let Ok(path) = border.build() {
            window.paint_path(path, snap.accent);
        }

        // 8 draggable resize handles
        for (hx, hy) in super::state::EditorState::resize_handle_centers(crop) {
            let p = to_pt(hx, hy);
            let h_outer = bounds(
                point(p.x - px(5.0), p.y - px(5.0)),
                size(px(10.0), px(10.0)),
            );
            let h_inner = bounds(point(p.x - px(3.5), p.y - px(3.5)), size(px(7.0), px(7.0)));
            window.paint_quad(fill(h_outer, snap.accent));
            window.paint_quad(fill(h_inner, cp.handle_inner));
        }
    } else {
        window.paint_quad(fill(viewport, cp.scrim_idle));
    }

    // 4. Paint zoomable pixel magnifier loupe near cursor while selecting/adjusting.
    if snap.show_loupe
        && let Some((cx_img, cy_img)) = snap.cursor_img_px
    {
        paint_magnifier_loupe(snap, cx_img, cy_img, viewport, &to_pt, window);
    }
}

fn paint_annotation<F>(
    ann: &AnnotationItem,
    selected: bool,
    to_pt: &F,
    scale_x: f32,
    window: &mut Window,
) where
    F: Fn(f32, f32) -> Point<Pixels>,
{
    match ann {
        AnnotationItem::Rect {
            x0,
            y0,
            x1,
            y1,
            color,
            stroke_width,
        } => {
            let p0 = to_pt(x0.min(*x1), y0.min(*y1));
            let p1 = to_pt(x0.max(*x1), y0.max(*y1));
            let mut pb = PathBuilder::stroke(px((stroke_width * scale_x).max(1.5)));
            pb.move_to(p0);
            pb.line_to(point(p1.x, p0.y));
            pb.line_to(p1);
            pb.line_to(point(p0.x, p1.y));
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color_to_hsla(*color, None));
            }
        }
        AnnotationItem::Ellipse {
            x0,
            y0,
            x1,
            y1,
            color,
            stroke_width,
        } => {
            let cx = (x0 + x1) * 0.5;
            let cy = (y0 + y1) * 0.5;
            let rx = ((x1 - x0) * 0.5).abs().max(1.0);
            let ry = ((y1 - y0) * 0.5).abs().max(1.0);
            let mut pb = PathBuilder::stroke(px((stroke_width * scale_x).max(1.5)));
            const STEPS: usize = 48;
            for i in 0..=STEPS {
                let theta = (i as f32 / STEPS as f32) * std::f32::consts::TAU;
                let pt = to_pt(cx + rx * theta.cos(), cy + ry * theta.sin());
                if i == 0 {
                    pb.move_to(pt);
                } else {
                    pb.line_to(pt);
                }
            }
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color_to_hsla(*color, None));
            }
        }
        AnnotationItem::Arrow {
            x0,
            y0,
            x1,
            y1,
            color,
            stroke_width,
        } => {
            // Exact shared arrow geometry: shaft stops cleanly inside arrowhead base so the
            // arrowhead tip stays razor-sharp and matches hit-testing & PNG export 1:1.
            if let Some(g) = compute_arrow_geometry(*x0, *y0, *x1, *y1, *stroke_width) {
                let hsla = color_to_hsla(*color, None);
                let mut shaft = PathBuilder::stroke(px((stroke_width * scale_x).max(1.5)));
                shaft.move_to(to_pt(g.start.0, g.start.1));
                shaft.line_to(to_pt(g.shaft_end.0, g.shaft_end.1));
                if let Ok(path) = shaft.build() {
                    window.paint_path(path, hsla);
                }
                let mut head = PathBuilder::fill();
                head.move_to(to_pt(g.tip.0, g.tip.1));
                head.line_to(to_pt(g.left_wing.0, g.left_wing.1));
                head.line_to(to_pt(g.right_wing.0, g.right_wing.1));
                head.close();
                if let Ok(path) = head.build() {
                    window.paint_path(path, hsla);
                }
            }
        }
        AnnotationItem::Line {
            x0,
            y0,
            x1,
            y1,
            color,
            stroke_width,
        } => {
            let mut pb = PathBuilder::stroke(px((stroke_width * scale_x).max(1.5)));
            pb.move_to(to_pt(*x0, *y0));
            pb.line_to(to_pt(*x1, *y1));
            if let Ok(path) = pb.build() {
                window.paint_path(path, color_to_hsla(*color, None));
            }
        }
        AnnotationItem::Pen {
            points,
            color,
            stroke_width,
        } => {
            if points.len() >= 2 {
                let mut pb = PathBuilder::stroke(px((stroke_width * scale_x).max(1.5)));
                for (i, &(x, y)) in points.iter().enumerate() {
                    if i == 0 {
                        pb.move_to(to_pt(x, y));
                    } else {
                        pb.line_to(to_pt(x, y));
                    }
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color_to_hsla(*color, None));
                }
            }
        }
        AnnotationItem::Highlighter {
            points,
            color,
            stroke_width,
        } => {
            if points.len() >= 2 {
                let hw = ((stroke_width * 3.2).max(14.0) * scale_x).max(8.0);
                let mut pb = PathBuilder::stroke(px(hw));
                for (i, &(x, y)) in points.iter().enumerate() {
                    if i == 0 {
                        pb.move_to(to_pt(x, y));
                    } else {
                        pb.line_to(to_pt(x, y));
                    }
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color_to_hsla(*color, Some(0.38)));
                }
            }
        }
        AnnotationItem::Callout {
            x0,
            y0,
            x1,
            y1,
            tail_x,
            tail_y,
            color,
            ..
        } => {
            let lx = x0.min(*x1);
            let rx = x0.max(*x1);
            let ty = y0.min(*y1);
            let by = y0.max(*y1);
            let w = (rx - lx).max(24.0);
            let cx = tail_x.clamp(lx + 16.0, rx - 16.0);
            let half_base = (w * 0.14).clamp(7.0, 16.0);
            let tl = (cx - half_base).max(lx + 8.0);
            let tr = (cx + half_base).min(rx - 8.0);

            let mut pb = PathBuilder::fill();
            pb.move_to(to_pt(lx, ty));
            pb.line_to(to_pt(rx, ty));
            pb.line_to(to_pt(rx, by));
            pb.line_to(to_pt(tr, by));
            pb.line_to(to_pt(*tail_x, *tail_y));
            pb.line_to(to_pt(tl, by));
            pb.line_to(to_pt(lx, by));
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color_to_hsla(*color, Some(0.92)));
            }
            if selected {
                let tp = to_pt(*tail_x, *tail_y);
                window.paint_quad(fill(
                    bounds(
                        point(tp.x - px(5.0), tp.y - px(5.0)),
                        size(px(10.0), px(10.0)),
                    ),
                    screenshot_canvas_palette().callout_handle,
                ));
            }
        }
        AnnotationItem::StepNumber {
            cx,
            cy,
            color,
            radius,
            ..
        } => {
            let r = (*radius * scale_x).max(10.0);
            let center = to_pt(*cx, *cy);
            let mut pb = PathBuilder::fill();
            const STEPS: usize = 28;
            for i in 0..=STEPS {
                let theta = (i as f32 / STEPS as f32) * std::f32::consts::TAU;
                let pt = point(
                    center.x + px(r * theta.cos()),
                    center.y + px(r * theta.sin()),
                );
                if i == 0 {
                    pb.move_to(pt);
                } else {
                    pb.line_to(pt);
                }
            }
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color_to_hsla(*color, None));
            }
        }
        AnnotationItem::Blur { x0, y0, x1, y1, .. } => {
            let p0 = to_pt(x0.min(*x1), y0.min(*y1));
            let p1 = to_pt(x0.max(*x1), y0.max(*y1));
            let rect = bounds(p0, Size::new(p1.x - p0.x, p1.y - p0.y));
            window.paint_quad(fill(rect, screenshot_canvas_palette().blur_tint));
        }
        AnnotationItem::Mosaic {
            x0,
            y0,
            x1,
            y1,
            block_size,
        } => {
            let lx = x0.min(*x1);
            let rx = x0.max(*x1);
            let ty = y0.min(*y1);
            let by = y0.max(*y1);
            let step = (*block_size).clamp(8, 24) as f32;
            let mut y = ty;
            let mut row_i = 0usize;
            while y < by {
                let ny = (y + step).min(by);
                let mut x = lx;
                let mut col_i = 0usize;
                while x < rx {
                    let nx = (x + step).min(rx);
                    let p0 = to_pt(x, y);
                    let p1 = to_pt(nx, ny);
                    let shade = if (row_i + col_i).is_multiple_of(2) {
                        screenshot_canvas_palette().mosaic_dark
                    } else {
                        screenshot_canvas_palette().mosaic_light
                    };
                    window.paint_quad(fill(bounds(p0, Size::new(p1.x - p0.x, p1.y - p0.y)), shade));
                    x = nx;
                    col_i += 1;
                }
                y = ny;
                row_i += 1;
            }
        }
        AnnotationItem::Text { .. } => {
            // Text labels and step numerals are rendered crisply as GPUI overlay divs in `window.rs`.
        }
    }
}

fn paint_magnifier_loupe<F>(
    snap: &CanvasPaintSnapshot,
    cx_img: f32,
    cy_img: f32,
    viewport: Bounds<Pixels>,
    to_pt: &F,
    window: &mut Window,
) where
    F: Fn(f32, f32) -> Point<Pixels>,
{
    let cursor_vp = to_pt(cx_img, cy_img);
    let loupe_size = 132.0f32;
    let margin = 20.0f32;
    let vw = f32::from(viewport.size.width);
    let vh = f32::from(viewport.size.height);
    let ox = f32::from(viewport.origin.x);
    let oy = f32::from(viewport.origin.y);

    let mut lx = f32::from(cursor_vp.x) + margin;
    let mut ly = f32::from(cursor_vp.y) + margin;
    if lx + loupe_size > ox + vw - 8.0 {
        lx = (f32::from(cursor_vp.x) - loupe_size - margin).max(ox + 8.0);
    }
    if ly + loupe_size > oy + vh - 36.0 {
        ly = (f32::from(cursor_vp.y) - loupe_size - margin).max(oy + 8.0);
    }

    let cp = screenshot_canvas_palette();
    let box_bounds = bounds(point(px(lx), px(ly)), size(px(loupe_size), px(loupe_size)));
    window.paint_quad(fill(box_bounds, cp.loupe_bg));

    let zoom = snap.loupe_zoom.clamp(2, 12) as i32;
    let half_cells = (loupe_size / (zoom as f32 * 2.0)).floor().max(4.0) as i32;
    let cell_px = loupe_size / (half_cells * 2 + 1) as f32;
    let center_x = cx_img.round() as i32;
    let center_y = cy_img.round() as i32;
    let mw = snap.monitor.width_px as i32;
    let mh = snap.monitor.height_px as i32;

    for dy in -half_cells..=half_cells {
        for dx in -half_cells..=half_cells {
            let sx = center_x + dx;
            let sy = center_y + dy;
            let col = if sx >= 0 && sx < mw && sy >= 0 && sy < mh {
                let off = ((sy as usize) * (mw as usize) + (sx as usize)) * 4;
                if off + 3 <= snap.monitor.rgba.len() {
                    let r = snap.monitor.rgba[off] as u32;
                    let g = snap.monitor.rgba[off + 1] as u32;
                    let b = snap.monitor.rgba[off + 2] as u32;
                    Hsla::from(gpui::Rgba {
                        r: r as f32 / 255.0,
                        g: g as f32 / 255.0,
                        b: b as f32 / 255.0,
                        a: 1.0,
                    })
                } else {
                    cp.loupe_oob
                }
            } else {
                cp.loupe_oob
            };
            let px0 = lx + (dx + half_cells) as f32 * cell_px;
            let py0 = ly + (dy + half_cells) as f32 * cell_px;
            window.paint_quad(fill(
                bounds(
                    point(px(px0), px(py0)),
                    size(px(cell_px + 0.5), px(cell_px + 0.5)),
                ),
                col,
            ));
        }
    }

    // Crosshair highlighting the exact center pixel
    let mid_x = lx + half_cells as f32 * cell_px;
    let mid_y = ly + half_cells as f32 * cell_px;
    let mut cross = PathBuilder::stroke(px(1.5));
    cross.move_to(point(px(mid_x), px(mid_y)));
    cross.line_to(point(px(mid_x + cell_px), px(mid_y)));
    cross.line_to(point(px(mid_x + cell_px), px(mid_y + cell_px)));
    cross.line_to(point(px(mid_x), px(mid_y + cell_px)));
    cross.close();
    if let Ok(path) = cross.build() {
        window.paint_path(path, snap.accent);
    }

    // Outer frame border
    let mut frame = PathBuilder::stroke(px(2.0));
    frame.move_to(point(px(lx), px(ly)));
    frame.line_to(point(px(lx + loupe_size), px(ly)));
    frame.line_to(point(px(lx + loupe_size), px(ly + loupe_size)));
    frame.line_to(point(px(lx), px(ly + loupe_size)));
    frame.close();
    if let Ok(path) = frame.build() {
        window.paint_path(path, cp.loupe_frame);
    }
}

pub(super) fn should_show_loupe(mode: SelectionDragMode, has_crop: bool) -> bool {
    !has_crop
        || matches!(
            mode,
            SelectionDragMode::Creating(_, _) | SelectionDragMode::ResizeHandle(_)
        )
}
