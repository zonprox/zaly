//! High-precision 1:1 annotated screenshot exporter: crops RGBA capture, applies Blur/Mosaic
//! pixel redactions, renders vector annotations & Vietnamese text via `usvg` + `resvg`, and
//! encodes lossless PNG.

use std::io::Cursor;

use image::{ImageFormat, RgbaImage};
use zalo_domain::model::{
    AnnotationItem, CropRect, build_callout_svg_path, compute_arrow_geometry,
};

use crate::error::MediaError;

/// Exported annotated screenshot artifact (`png_bytes`, dimensions, and tightly packed RGBA8).
#[derive(Clone, Debug)]
pub struct ExportedScreenshot {
    pub png_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Crop `src_rgba` (`src_w × src_h`) to `crop`, apply Blur/Mosaic redactions, composite all
/// vector & text annotations with `font_ttf` (embedded Inter) via `resvg`, and encode PNG.
pub fn export_annotated_screenshot(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    crop: CropRect,
    annotations: &[AnnotationItem],
    font_ttf: Option<&[u8]>,
) -> Result<ExportedScreenshot, MediaError> {
    if src_w == 0 || src_h == 0 || !crop.is_valid() {
        return Err(MediaError::Image("invalid screenshot crop bounds".into()));
    }
    let expected = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| MediaError::Image("source screenshot dimensions overflow".into()))?;
    if src_rgba.len() < expected {
        return Err(MediaError::Image(
            "truncated source screenshot buffer".into(),
        ));
    }

    let cx = crop.x.min(src_w.saturating_sub(1));
    let cy = crop.y.min(src_h.saturating_sub(1));
    let cw = crop.width.min(src_w - cx);
    let ch = crop.height.min(src_h - cy);
    if cw == 0 || ch == 0 {
        return Err(MediaError::Image("empty screenshot crop".into()));
    }

    let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
    let src_stride = (src_w as usize) * 4;
    let dst_stride = (cw as usize) * 4;
    for row in 0..ch as usize {
        let s_off = (cy as usize + row) * src_stride + (cx as usize) * 4;
        let d_off = row * dst_stride;
        out[d_off..d_off + dst_stride].copy_from_slice(&src_rgba[s_off..s_off + dst_stride]);
    }

    // 1. Apply pixel-level redactions (Blur / Mosaic) directly onto the cropped RGBA pixels.
    let crop_bounds = RectPx {
        x: cx,
        y: cy,
        w: cw,
        h: ch,
    };
    for ann in annotations {
        match ann {
            AnnotationItem::Blur {
                x0,
                y0,
                x1,
                y1,
                strength,
            } => {
                if let Some(rect) = local_rect((*x0, *y0), (*x1, *y1), crop_bounds) {
                    apply_box_blur(&mut out, cw, rect, (*strength).clamp(2, 24));
                }
            }
            AnnotationItem::Mosaic {
                x0,
                y0,
                x1,
                y1,
                block_size,
            } => {
                if let Some(rect) = local_rect((*x0, *y0), (*x1, *y1), crop_bounds) {
                    apply_mosaic(&mut out, cw, rect, (*block_size).clamp(4, 48));
                }
            }
            _ => {}
        }
    }

    // 2. Composite crisp anti-aliased vector & text annotations via `usvg` + `resvg`.
    let has_vectors = annotations.iter().any(|a| {
        !matches!(
            a,
            AnnotationItem::Blur { .. } | AnnotationItem::Mosaic { .. }
        )
    });
    if has_vectors {
        let svg = build_annotations_svg(cw, ch, cx as f32, cy as f32, annotations);
        composite_svg_over_rgba(&mut out, cw, ch, &svg, font_ttf)?;
    }

    let img = RgbaImage::from_raw(cw, ch, out.clone())
        .ok_or_else(|| MediaError::Image("failed to wrap exported screenshot RGBA".into()))?;
    let mut png_bytes = Vec::new();
    let mut cursor = Cursor::new(&mut png_bytes);
    img.write_to(&mut cursor, ImageFormat::Png)
        .map_err(|e| MediaError::Image(format!("encode screenshot png: {e}")))?;

    Ok(ExportedScreenshot {
        png_bytes,
        width: cw,
        height: ch,
        rgba: out,
    })
}

#[derive(Clone, Copy)]
struct RectPx {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

fn local_rect(p0: (f32, f32), p1: (f32, f32), crop: RectPx) -> Option<RectPx> {
    let lx = (p0.0.min(p1.0) - crop.x as f32)
        .clamp(0.0, crop.w as f32)
        .round() as u32;
    let ly = (p0.1.min(p1.1) - crop.y as f32)
        .clamp(0.0, crop.h as f32)
        .round() as u32;
    let rx = (p0.0.max(p1.0) - crop.x as f32)
        .clamp(0.0, crop.w as f32)
        .round() as u32;
    let ry = (p0.1.max(p1.1) - crop.y as f32)
        .clamp(0.0, crop.h as f32)
        .round() as u32;
    let rw = rx.saturating_sub(lx);
    let rh = ry.saturating_sub(ly);
    (rw > 0 && rh > 0).then_some(RectPx {
        x: lx,
        y: ly,
        w: rw,
        h: rh,
    })
}

fn apply_mosaic(rgba: &mut [u8], img_w: u32, rect: RectPx, block: u32) {
    let RectPx {
        x: rx,
        y: ry,
        w: rw,
        h: rh,
    } = rect;
    let stride = (img_w as usize) * 4;
    let b = block.max(4);
    let mut by = ry;
    while by < ry + rh {
        let bh = b.min(ry + rh - by);
        let mut bx = rx;
        while bx < rx + rw {
            let bw = b.min(rx + rw - bx);
            let mut sr = 0u64;
            let mut sg = 0u64;
            let mut sb = 0u64;
            let mut cnt = 0u64;
            for y in by..by + bh {
                let row = y as usize * stride;
                for x in bx..bx + bw {
                    let off = row + x as usize * 4;
                    sr += rgba[off] as u64;
                    sg += rgba[off + 1] as u64;
                    sb += rgba[off + 2] as u64;
                    cnt += 1;
                }
            }
            if let Some(avg_r) = sr.checked_div(cnt) {
                let avg_r = avg_r as u8;
                let avg_g = (sg / cnt) as u8;
                let avg_b = (sb / cnt) as u8;
                for y in by..by + bh {
                    let row = y as usize * stride;
                    for x in bx..bx + bw {
                        let off = row + x as usize * 4;
                        rgba[off] = avg_r;
                        rgba[off + 1] = avg_g;
                        rgba[off + 2] = avg_b;
                        rgba[off + 3] = 255;
                    }
                }
            }
            bx += b;
        }
        by += b;
    }
}

fn apply_box_blur(rgba: &mut [u8], img_w: u32, rect: RectPx, radius: u32) {
    let RectPx {
        x: rx,
        y: ry,
        w: rw,
        h: rh,
    } = rect;
    let stride = (img_w as usize) * 4;
    let r = radius.clamp(2, 18) as i32;
    let mut tmp = vec![0u8; (rw as usize) * (rh as usize) * 4];
    for _pass in 0..2 {
        // Horizontal pass
        for dy in 0..rh as usize {
            let y = ry as usize + dy;
            for dx in 0..rw as usize {
                let mut sr = 0u32;
                let mut sg = 0u32;
                let mut sb = 0u32;
                let mut cnt = 0u32;
                for k in -r..=r {
                    let sx = (dx as i32 + k).clamp(0, rw as i32 - 1) as usize + rx as usize;
                    let off = y * stride + sx * 4;
                    sr += rgba[off] as u32;
                    sg += rgba[off + 1] as u32;
                    sb += rgba[off + 2] as u32;
                    cnt += 1;
                }
                let t_off = (dy * rw as usize + dx) * 4;
                tmp[t_off] = (sr / cnt) as u8;
                tmp[t_off + 1] = (sg / cnt) as u8;
                tmp[t_off + 2] = (sb / cnt) as u8;
                tmp[t_off + 3] = 255;
            }
        }
        // Vertical pass
        for dy in 0..rh as usize {
            let y = ry as usize + dy;
            for dx in 0..rw as usize {
                let mut sr = 0u32;
                let mut sg = 0u32;
                let mut sb = 0u32;
                let mut cnt = 0u32;
                for k in -r..=r {
                    let sy = (dy as i32 + k).clamp(0, rh as i32 - 1) as usize;
                    let t_off = (sy * rw as usize + dx) * 4;
                    sr += tmp[t_off] as u32;
                    sg += tmp[t_off + 1] as u32;
                    sb += tmp[t_off + 2] as u32;
                    cnt += 1;
                }
                let off = y * stride + (rx as usize + dx) * 4;
                rgba[off] = (sr / cnt) as u8;
                rgba[off + 1] = (sg / cnt) as u8;
                rgba[off + 2] = (sb / cnt) as u8;
                rgba[off + 3] = 255;
            }
        }
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn build_annotations_svg(
    w: u32,
    h: u32,
    ox: f32,
    oy: f32,
    annotations: &[AnnotationItem],
) -> String {
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">"#
    );
    for ann in annotations {
        match ann {
            AnnotationItem::Rect {
                x0,
                y0,
                x1,
                y1,
                color,
                stroke_width,
            } => {
                let lx = x0.min(*x1) - ox;
                let ty = y0.min(*y1) - oy;
                let rw = (x1 - x0).abs();
                let rh = (y1 - y0).abs();
                svg.push_str(&format!(
                    r#"<rect x="{lx:.1}" y="{ty:.1}" width="{rw:.1}" height="{rh:.1}" rx="3" fill="none" stroke="{}" stroke-width="{stroke_width:.1}" stroke-opacity="{:.2}"/>"#,
                    color.hex_css(),
                    color.alpha_f32()
                ));
            }
            AnnotationItem::Ellipse {
                x0,
                y0,
                x1,
                y1,
                color,
                stroke_width,
            } => {
                let cx = (x0 + x1) * 0.5 - ox;
                let cy = (y0 + y1) * 0.5 - oy;
                let rx = ((x1 - x0) * 0.5).abs();
                let ry = ((y1 - y0) * 0.5).abs();
                svg.push_str(&format!(
                    r#"<ellipse cx="{cx:.1}" cy="{cy:.1}" rx="{rx:.1}" ry="{ry:.1}" fill="none" stroke="{}" stroke-width="{stroke_width:.1}" stroke-opacity="{:.2}"/>"#,
                    color.hex_css(),
                    color.alpha_f32()
                ));
            }
            AnnotationItem::Arrow {
                x0,
                y0,
                x1,
                y1,
                color,
                stroke_width,
            } => {
                if let Some(g) =
                    compute_arrow_geometry(x0 - ox, y0 - oy, x1 - ox, y1 - oy, *stroke_width)
                {
                    let hex = color.hex_css();
                    let op = color.alpha_f32();
                    svg.push_str(&format!(
                        r#"<line x1="{:.1}" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="{hex}" stroke-width="{stroke_width:.1}" stroke-linecap="round" stroke-opacity="{op:.2}"/>"#,
                        g.start.0, g.start.1, g.shaft_end.0, g.shaft_end.1
                    ));
                    svg.push_str(&format!(
                        r#"<polygon points="{:.1},{:.1} {:.1},{:.1} {:.1},{:.1}" fill="{hex}" fill-opacity="{op:.2}"/>"#,
                        g.tip.0, g.tip.1, g.left_wing.0, g.left_wing.1, g.right_wing.0, g.right_wing.1
                    ));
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
                svg.push_str(&format!(
                    r#"<line x1="{:.1}" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="{}" stroke-width="{stroke_width:.1}" stroke-linecap="round" stroke-opacity="{:.2}"/>"#,
                    x0 - ox,
                    y0 - oy,
                    x1 - ox,
                    y1 - oy,
                    color.hex_css(),
                    color.alpha_f32()
                ));
            }
            AnnotationItem::Pen {
                points,
                color,
                stroke_width,
            } => {
                if points.len() >= 2 {
                    let pts: String = points
                        .iter()
                        .map(|(px, py)| format!("{:.1},{:.1}", px - ox, py - oy))
                        .collect::<Vec<_>>()
                        .join(" ");
                    svg.push_str(&format!(
                        r#"<polyline points="{pts}" fill="none" stroke="{}" stroke-width="{stroke_width:.1}" stroke-linecap="round" stroke-linejoin="round" stroke-opacity="{:.2}"/>"#,
                        color.hex_css(),
                        color.alpha_f32()
                    ));
                }
            }
            AnnotationItem::Highlighter {
                points,
                color,
                stroke_width,
            } => {
                if points.len() >= 2 {
                    let pts: String = points
                        .iter()
                        .map(|(px, py)| format!("{:.1},{:.1}", px - ox, py - oy))
                        .collect::<Vec<_>>()
                        .join(" ");
                    let hw = (stroke_width * 3.2).max(14.0);
                    svg.push_str(&format!(
                        r#"<polyline points="{pts}" fill="none" stroke="{}" stroke-width="{hw:.1}" stroke-linecap="round" stroke-linejoin="round" stroke-opacity="0.38"/>"#,
                        color.hex_css()
                    ));
                }
            }
            AnnotationItem::Text {
                x,
                y,
                text,
                color,
                font_size,
            } => {
                if !text.trim().is_empty() {
                    let tx = x - ox;
                    let mut ty = y - oy + font_size;
                    let hex = color.hex_css();
                    for line in text.lines() {
                        svg.push_str(&format!(
                            r#"<text x="{tx:.1}" y="{ty:.1}" font-family="Inter, sans-serif" font-size="{font_size:.1}" font-weight="600" fill="{hex}">{}</text>"#,
                            xml_escape(line)
                        ));
                        ty += font_size * 1.3;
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
                text,
                color,
                stroke_width,
            } => {
                let d = build_callout_svg_path(
                    x0 - ox,
                    y0 - oy,
                    x1 - ox,
                    y1 - oy,
                    tail_x - ox,
                    tail_y - oy,
                );
                let hex = color.hex_css();
                svg.push_str(&format!(
                    r#"<path d="{d}" fill="{hex}" fill-opacity="0.92" stroke="{hex}" stroke-width="{stroke_width:.1}" stroke-linejoin="round"/>"#
                ));
                if !text.trim().is_empty() {
                    let lx = x0.min(*x1) - ox + 10.0;
                    let ty = y0.min(*y1) - oy + 24.0;
                    let ink = if color.rgb == 0xFFFFFF || color.rgb == 0xEAB308 {
                        "#111113"
                    } else {
                        "#FFFFFF"
                    };
                    svg.push_str(&format!(
                        r#"<text x="{lx:.1}" y="{ty:.1}" font-family="Inter, sans-serif" font-size="15" font-weight="600" fill="{ink}">{}</text>"#,
                        xml_escape(text.trim())
                    ));
                }
            }
            AnnotationItem::StepNumber {
                cx,
                cy,
                number,
                color,
                radius,
            } => {
                let x = cx - ox;
                let y = cy - oy;
                let hex = color.hex_css();
                let ink = if color.rgb == 0xFFFFFF || color.rgb == 0xEAB308 {
                    "#111113"
                } else {
                    "#FFFFFF"
                };
                let fs = (radius * 1.15).max(12.0);
                svg.push_str(&format!(
                    r##"<circle cx="{x:.1}" cy="{y:.1}" r="{radius:.1}" fill="{hex}" stroke="#FFFFFF" stroke-width="2"/>"##
                ));
                svg.push_str(&format!(
                    r#"<text x="{x:.1}" y="{:.1}" text-anchor="middle" font-family="Inter, sans-serif" font-size="{fs:.1}" font-weight="700" fill="{ink}">{number}</text>"#,
                    y + fs * 0.36
                ));
            }
            AnnotationItem::Blur { .. } | AnnotationItem::Mosaic { .. } => {}
        }
    }
    svg.push_str("</svg>");
    svg
}

fn composite_svg_over_rgba(
    dst_rgba: &mut [u8],
    w: u32,
    h: u32,
    svg: &str,
    font_ttf: Option<&[u8]>,
) -> Result<(), MediaError> {
    let opt = usvg::Options::default();
    let font_bytes = font_ttf.map(|b| b.to_vec());
    let font_resolver = usvg::FontdbResolver::new(move || {
        let mut db = usvg::fontdb::Database::new();
        if let Some(bytes) = font_bytes {
            db.load_font_data(bytes);
        }
        db
    });
    let resolvers = usvg::Resolvers {
        font: &font_resolver,
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(svg, &opt, &resolvers)
        .map_err(|e| MediaError::Image(format!("parse annotation svg: {e}")))?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)
        .ok_or_else(|| MediaError::Image("allocate annotation pixmap".into()))?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );

    // Alpha-composite premultiplied RGBA from tiny-skia over straight RGBA destination.
    let src = pixmap.data();
    for (d, s) in dst_rgba
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        let sa = s[3] as u32;
        if sa == 0 {
            continue;
        }
        if sa == 255 {
            d[0] = s[0];
            d[1] = s[1];
            d[2] = s[2];
            d[3] = 255;
        } else {
            let inv = 255 - sa;
            d[0] = (s[0] as u32 + (d[0] as u32 * inv + 127) / 255).min(255) as u8;
            d[1] = (s[1] as u32 + (d[1] as u32 * inv + 127) / 255).min(255) as u8;
            d[2] = (s[2] as u32 + (d[2] as u32 * inv + 127) / 255).min(255) as u8;
            d[3] = 255;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zalo_domain::model::AnnotationColor;

    #[test]
    fn exports_cropped_png_with_arrow_mosaic_and_step_stamp() {
        let src = vec![240u8; 160 * 120 * 4];
        let crop = CropRect {
            x: 10,
            y: 10,
            width: 100,
            height: 80,
        };
        let anns = vec![
            AnnotationItem::Arrow {
                x0: 20.0,
                y0: 20.0,
                x1: 90.0,
                y1: 60.0,
                color: AnnotationColor::RED,
                stroke_width: 4.0,
            },
            AnnotationItem::Mosaic {
                x0: 15.0,
                y0: 50.0,
                x1: 55.0,
                y1: 80.0,
                block_size: 8,
            },
            AnnotationItem::StepNumber {
                cx: 80.0,
                cy: 30.0,
                number: 1,
                color: AnnotationColor::BLUE,
                radius: 12.0,
            },
        ];
        let res = export_annotated_screenshot(&src, 160, 120, crop, &anns, None).expect("export");
        assert_eq!(res.width, 100);
        assert_eq!(res.height, 80);
        assert!(res.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        // Arrow shaft midpoint at local (45, 30) and arrowhead interior at local (73, 46) must be red.
        let shaft_off = (30 * 100 + 45) * 4;
        assert!(res.rgba[shaft_off] > 200);
        assert!(res.rgba[shaft_off + 1] < 120);
        let head_off = (46 * 100 + 73) * 4;
        assert!(res.rgba[head_off] > 200);
        assert!(res.rgba[head_off + 1] < 120);
    }
}
