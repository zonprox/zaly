//! Pure annotation data model and unified geometry helpers shared identically between the GPUI
//! screenshot editor preview, hit-testing, and `zalo-media` PNG export.

use serde::{Deserialize, Serialize};

/// Active drawing / editing tool in the built-in screenshot annotation editor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationTool {
    #[default]
    Select,
    Rect,
    Ellipse,
    Arrow,
    Line,
    Pen,
    Highlighter,
    Text,
    Callout,
    StepNumber,
    Blur,
    Mosaic,
}

/// RGBA color packed as `0xRRGGBB` plus opacity (`0..=255`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationColor {
    pub rgb: u32,
    pub alpha: u8,
}

impl AnnotationColor {
    pub const RED: Self = Self {
        rgb: 0xEF4444,
        alpha: 255,
    };
    pub const ORANGE: Self = Self {
        rgb: 0xF97316,
        alpha: 255,
    };
    pub const YELLOW: Self = Self {
        rgb: 0xEAB308,
        alpha: 255,
    };
    pub const GREEN: Self = Self {
        rgb: 0x22C55E,
        alpha: 255,
    };
    pub const CYAN: Self = Self {
        rgb: 0x06B6D4,
        alpha: 255,
    };
    pub const BLUE: Self = Self {
        rgb: 0x0071E3,
        alpha: 255,
    };
    pub const PURPLE: Self = Self {
        rgb: 0xA855F7,
        alpha: 255,
    };
    pub const WHITE: Self = Self {
        rgb: 0xFFFFFF,
        alpha: 255,
    };
    pub const BLACK: Self = Self {
        rgb: 0x111113,
        alpha: 255,
    };

    pub const PALETTE: [Self; 8] = [
        Self::RED,
        Self::ORANGE,
        Self::YELLOW,
        Self::GREEN,
        Self::BLUE,
        Self::PURPLE,
        Self::WHITE,
        Self::BLACK,
    ];

    pub fn hex_css(self) -> String {
        format!("#{:06x}", self.rgb & 0x00FF_FFFF)
    }

    pub fn alpha_f32(self) -> f32 {
        self.alpha as f32 / 255.0
    }
}

/// Crop rectangle in captured image pixel coordinates (`[x, y, width, height]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl CropRect {
    pub fn from_points(x0: f32, y0: f32, x1: f32, y1: f32, max_w: u32, max_h: u32) -> Self {
        let lo_x = x0.min(x1).clamp(0.0, max_w as f32).round() as u32;
        let lo_y = y0.min(y1).clamp(0.0, max_h as f32).round() as u32;
        let hi_x = x0.max(x1).clamp(0.0, max_w as f32).round() as u32;
        let hi_y = y0.max(y1).clamp(0.0, max_h as f32).round() as u32;
        Self {
            x: lo_x,
            y: lo_y,
            width: hi_x.saturating_sub(lo_x),
            height: hi_y.saturating_sub(lo_y),
        }
    }

    pub fn is_valid(self) -> bool {
        self.width >= 2 && self.height >= 2
    }

    pub fn right(self) -> u32 {
        self.x.saturating_add(self.width)
    }

    pub fn bottom(self) -> u32 {
        self.y.saturating_add(self.height)
    }
}

/// Single vector or privacy-redaction annotation stored in full-capture image pixel coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum AnnotationItem {
    Rect {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: AnnotationColor,
        stroke_width: f32,
    },
    Ellipse {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: AnnotationColor,
        stroke_width: f32,
    },
    Arrow {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: AnnotationColor,
        stroke_width: f32,
    },
    Line {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: AnnotationColor,
        stroke_width: f32,
    },
    Pen {
        points: Vec<(f32, f32)>,
        color: AnnotationColor,
        stroke_width: f32,
    },
    Highlighter {
        points: Vec<(f32, f32)>,
        color: AnnotationColor,
        stroke_width: f32,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
        color: AnnotationColor,
        font_size: f32,
    },
    Callout {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        tail_x: f32,
        tail_y: f32,
        text: String,
        color: AnnotationColor,
        stroke_width: f32,
    },
    StepNumber {
        cx: f32,
        cy: f32,
        number: u32,
        color: AnnotationColor,
        radius: f32,
    },
    Blur {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        strength: u32,
    },
    Mosaic {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        block_size: u32,
    },
}

impl AnnotationItem {
    /// Translate an annotation by `(dx, dy)` in image-pixel coordinates (used by Select drag).
    pub fn translate(&mut self, dx: f32, dy: f32) {
        match self {
            Self::Rect { x0, y0, x1, y1, .. }
            | Self::Ellipse { x0, y0, x1, y1, .. }
            | Self::Arrow { x0, y0, x1, y1, .. }
            | Self::Line { x0, y0, x1, y1, .. }
            | Self::Blur { x0, y0, x1, y1, .. }
            | Self::Mosaic { x0, y0, x1, y1, .. } => {
                *x0 += dx;
                *y0 += dy;
                *x1 += dx;
                *y1 += dy;
            }
            Self::Pen { points, .. } | Self::Highlighter { points, .. } => {
                for (px, py) in points {
                    *px += dx;
                    *py += dy;
                }
            }
            Self::Text { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            Self::Callout {
                x0,
                y0,
                x1,
                y1,
                tail_x,
                tail_y,
                ..
            } => {
                *x0 += dx;
                *y0 += dy;
                *x1 += dx;
                *y1 += dy;
                *tail_x += dx;
                *tail_y += dy;
            }
            Self::StepNumber { cx, cy, .. } => {
                *cx += dx;
                *cy += dy;
            }
        }
    }

    /// Hit-test whether point `(px, py)` falls on or near this annotation (in image-pixel coords).
    pub fn hit_test(&self, px: f32, py: f32, tol: f32) -> bool {
        match self {
            Self::Rect { x0, y0, x1, y1, .. }
            | Self::Ellipse { x0, y0, x1, y1, .. }
            | Self::Blur { x0, y0, x1, y1, .. }
            | Self::Mosaic { x0, y0, x1, y1, .. } => {
                let lx = x0.min(*x1) - tol;
                let rx = x0.max(*x1) + tol;
                let ty = y0.min(*y1) - tol;
                let by = y0.max(*y1) + tol;
                px >= lx && px <= rx && py >= ty && py <= by
            }
            Self::Arrow {
                x0,
                y0,
                x1,
                y1,
                stroke_width,
                ..
            } => arrow_hit_test(*x0, *y0, *x1, *y1, *stroke_width, px, py, tol),
            Self::Line { x0, y0, x1, y1, .. } => {
                point_segment_dist(px, py, *x0, *y0, *x1, *y1) <= tol
            }
            Self::Pen { points, .. } | Self::Highlighter { points, .. } => points
                .windows(2)
                .any(|w| point_segment_dist(px, py, w[0].0, w[0].1, w[1].0, w[1].1) <= tol + 4.0),
            Self::Text {
                x,
                y,
                text,
                font_size,
                ..
            } => {
                let est_w = (text.chars().count().max(2) as f32) * (*font_size * 0.6);
                let est_h = *font_size * 1.4;
                px >= *x - tol && px <= *x + est_w + tol && py >= *y - tol && py <= *y + est_h + tol
            }
            Self::Callout {
                x0,
                y0,
                x1,
                y1,
                tail_x,
                tail_y,
                ..
            } => {
                let lx = x0.min(*x1) - tol;
                let rx = x0.max(*x1) + tol;
                let ty = y0.min(*y1) - tol;
                let by = y0.max(*y1) + tol;
                (px >= lx && px <= rx && py >= ty && py <= by)
                    || ((px - *tail_x).hypot(py - *tail_y) <= tol + 8.0)
            }
            Self::StepNumber { cx, cy, radius, .. } => (px - *cx).hypot(py - *cy) <= *radius + tol,
        }
    }
}

/// Unified arrow geometry shared identically by GPUI preview, hit-testing, and SVG/PNG export.
///
/// The shaft terminates cleanly at `shaft_end` inside the base of the arrowhead triangle so the
/// stroke cap NEVER protrudes beyond the sharp arrowhead `tip`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArrowGeometry {
    pub start: (f32, f32),
    pub shaft_end: (f32, f32),
    pub tip: (f32, f32),
    pub left_wing: (f32, f32),
    pub right_wing: (f32, f32),
    pub head_len: f32,
}

/// Compute unified arrow geometry for a segment `(x0, y0) -> (x1, y1)` with `stroke_width`.
pub fn compute_arrow_geometry(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    stroke_width: f32,
) -> Option<ArrowGeometry> {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = dx.hypot(dy);
    if len < 1.5 {
        return None;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    let sw = stroke_width.clamp(1.5, 24.0);
    let head_len = (sw * 3.8).clamp(13.0, 36.0).min(len * 0.48);
    let head_half_w = head_len * 0.44;
    let base_x = x1 - ux * head_len;
    let base_y = y1 - uy * head_len;
    // Terminate shaft cleanly inside the head base (85% back from tip) so rounded/butt shaft
    // ends never poke past the tip or leave a gap at the neck.
    let shaft_back = head_len * 0.85;
    let shaft_end = (x1 - ux * shaft_back, y1 - uy * shaft_back);

    Some(ArrowGeometry {
        start: (x0, y0),
        shaft_end,
        tip: (x1, y1),
        left_wing: (base_x + px * head_half_w, base_y + py * head_half_w),
        right_wing: (base_x - px * head_half_w, base_y - py * head_half_w),
        head_len,
    })
}

/// Hit-test an arrow using the exact [`compute_arrow_geometry`] shaft & arrowhead triangle.
pub fn arrow_hit_test(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    stroke_width: f32,
    px: f32,
    py: f32,
    tol: f32,
) -> bool {
    let Some(g) = compute_arrow_geometry(x0, y0, x1, y1, stroke_width) else {
        return false;
    };
    let eff_tol = tol + stroke_width * 0.5;
    if point_segment_dist(px, py, g.start.0, g.start.1, g.shaft_end.0, g.shaft_end.1) <= eff_tol {
        return true;
    }
    point_in_triangle((px, py), g.tip, g.left_wing, g.right_wing)
        || point_segment_dist(px, py, g.tip.0, g.tip.1, g.left_wing.0, g.left_wing.1) <= tol
        || point_segment_dist(px, py, g.tip.0, g.tip.1, g.right_wing.0, g.right_wing.1) <= tol
}

/// Compute unified single-path SVG `d` string for a seamless speech bubble (rounded rect + tail).
pub fn build_callout_svg_path(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    tail_x: f32,
    tail_y: f32,
) -> String {
    let lx = x0.min(x1);
    let rx = x0.max(x1);
    let ty = y0.min(y1);
    let by = y0.max(y1);
    let w = (rx - lx).max(24.0);
    let h = (by - ty).max(24.0);
    let r = (w.min(h) * 0.22).clamp(6.0, 14.0);

    // Anchor tail cleanly on the bottom edge (clamped inside the rounded corner insets).
    let cx = tail_x.clamp(lx + r + 10.0, rx - r - 10.0);
    let half_base = (w * 0.14).clamp(7.0, 16.0);
    let t_left = (cx - half_base).max(lx + r + 2.0);
    let t_right = (cx + half_base).min(rx - r - 2.0);

    format!(
        "M {a:.1},{ty:.1} L {b:.1},{ty:.1} Q {rx:.1},{ty:.1} {rx:.1},{c:.1} \
         L {rx:.1},{d:.1} Q {rx:.1},{by:.1} {b:.1},{by:.1} \
         L {t_right:.1},{by:.1} L {tail_x:.1},{tail_y:.1} L {t_left:.1},{by:.1} \
         L {a:.1},{by:.1} Q {lx:.1},{by:.1} {lx:.1},{d:.1} \
         L {lx:.1},{c:.1} Q {lx:.1},{ty:.1} {a:.1},{ty:.1} Z",
        a = lx + r,
        b = rx - r,
        c = ty + r,
        d = by - r,
    )
}

fn point_segment_dist(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let vx = x1 - x0;
    let vy = y1 - y0;
    let wx = px - x0;
    let wy = py - y0;
    let c1 = vx * wx + vy * wy;
    if c1 <= 0.0 {
        return (px - x0).hypot(py - y0);
    }
    let c2 = vx * vx + vy * vy;
    if c2 <= c1 {
        return (px - x1).hypot(py - y1);
    }
    let t = c1 / c2;
    let proj_x = x0 + t * vx;
    let proj_y = y0 + t * vy;
    (px - proj_x).hypot(py - proj_y)
}

fn point_in_triangle(p: (f32, f32), a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let sign = |p1: (f32, f32), p2: (f32, f32), p3: (f32, f32)| -> f32 {
        (p1.0 - p3.0) * (p2.1 - p3.1) - (p2.0 - p3.0) * (p1.1 - p3.1)
    };
    let d1 = sign(p, a, b);
    let d2 = sign(p, b, c);
    let d3 = sign(p, c, a);
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_neg && has_pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_arrow_shaft_never_overshoots_tip() {
        let g = compute_arrow_geometry(10.0, 20.0, 210.0, 20.0, 4.0).expect("valid arrow");
        assert_eq!(g.tip, (210.0, 20.0));
        assert!(g.shaft_end.0 < g.tip.0 - 5.0);
        assert!(g.left_wing.0 < g.shaft_end.0);
        assert!(g.right_wing.0 < g.shaft_end.0);
        assert!(arrow_hit_test(
            10.0, 20.0, 210.0, 20.0, 4.0, 100.0, 21.0, 4.0
        ));
        assert!(arrow_hit_test(
            10.0, 20.0, 210.0, 20.0, 4.0, 205.0, 20.0, 4.0
        ));
        assert!(!arrow_hit_test(
            10.0, 20.0, 210.0, 20.0, 4.0, 225.0, 20.0, 4.0
        ));
    }

    #[test]
    fn callout_svg_path_is_closed_single_silhouette() {
        let d = build_callout_svg_path(20.0, 20.0, 180.0, 90.0, 70.0, 125.0);
        assert!(d.starts_with("M "));
        assert!(d.ends_with(" Z"));
        assert!(d.contains("70.0,125.0"));
    }
}
