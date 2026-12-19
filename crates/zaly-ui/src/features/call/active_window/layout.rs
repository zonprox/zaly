//! Layout geometry calculations and dock labels for the active call window.

use zalo_domain::i18n::{Lang, t};

/// Labels for the 7 buttons on the call dock control bar, in exact order
/// `[mic, spk, cam, scr, dev, mem, end]`.
pub fn dock_label_texts(lang: Lang) -> [&'static str; 7] {
    [
        t(lang, "Micro", "Mic"),
        t(lang, "Loa", "Speaker"),
        t(lang, "Camera", "Camera"),
        t(lang, "Màn hình", "Screen"),
        t(lang, "Thiết bị", "Devices"),
        t(lang, "Thành viên", "Members"),
        t(lang, "Kết thúc", "End"),
    ]
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Compute a perfectly centered `contain` rectangle for image/video `(iw × ih)` inside frame `(rw × rh)` —
/// preserves 100% original aspect ratio so vertical `9:16` video is never cropped or stretched.
pub fn fit_contain(iw: f64, ih: f64, rw: f64, rh: f64) -> TileRect {
    if iw <= 0.0 || ih <= 0.0 || rw <= 0.0 || rh <= 0.0 {
        return TileRect {
            x: 0.0,
            y: 0.0,
            w: rw.max(0.0),
            h: rh.max(0.0),
        };
    }
    let scale = (rw / iw).min(rh / ih);
    let dw = (iw * scale).max(1.0);
    let dh = (ih * scale).max(1.0);
    TileRect {
        x: ((rw - dw) / 2.0).max(0.0),
        y: ((rh - dh) / 2.0).max(0.0),
        w: dw,
        h: dh,
    }
}

/// Compute 1:1 window dimensions from the peer video aspect ratio.
pub fn fit_size_for_video(vw: u32, vh: u32, max_w: f64, max_h: f64) -> (f64, f64) {
    let max_w = max_w.max(480.0);
    let max_h = max_h.max(480.0);
    if vw == 0 || vh == 0 {
        return (460.0_f64.min(max_w), 560.0_f64.min(max_h));
    }
    let aspect = (vw as f64) / (vh as f64);
    if aspect >= 1.15 {
        return (860.0_f64.min(max_w), 560.0_f64.min(max_h));
    }
    const CHROME_H: f64 = 128.0;
    let height = 760.0_f64.min(max_h).max(520.0);
    let ideal_w = ((height - CHROME_H).max(280.0) * aspect).round();
    let width = ideal_w.clamp(420.0, 860.0_f64.min(max_w));
    (width, height)
}

/// Compute group call window dimensions from participant count.
pub fn window_size_for_count(n: usize, max_w: f64, max_h: f64) -> (f64, f64) {
    let (w, h): (f64, f64) = if n <= 2 {
        (960.0, 560.0)
    } else if n <= 4 {
        (940.0, 600.0)
    } else if n <= 6 {
        (980.0, 640.0)
    } else if n <= 9 {
        (1100.0, 700.0)
    } else {
        (1200.0, 760.0)
    };
    (w.min(max_w).max(640.0), h.min(max_h).max(480.0))
}

/// Grid layout algorithm optimizing tile area for multiple participants.
pub fn gallery_layout(n: usize, w: f64, h: f64, gap: f64, aspect: f64) -> Vec<TileRect> {
    if n == 0 || w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let mut best: Option<(usize, usize, f64, f64, f64, usize)> = None;
    for c in 1..=n {
        let r = n.div_ceil(c);
        let cell_w = (w - (c as f64 - 1.0) * gap) / c as f64;
        let cell_h = (h - (r as f64 - 1.0) * gap) / r as f64;
        if cell_w <= 0.0 || cell_h <= 0.0 {
            continue;
        }
        let tw = cell_w.min(cell_h * aspect);
        let th = tw / aspect;
        let area = tw * th;
        let waste = r * c - n;
        let better = match best {
            None => true,
            Some((_, _, _, _, ba, bw)) => {
                area > ba + 0.5 || ((area - ba).abs() <= 0.5 && waste < bw)
            }
        };
        if better {
            best = Some((c, r, tw, th, area, waste));
        }
    }
    let Some((cols, rows, tw, th, _, _)) = best else {
        return Vec::new();
    };
    let tw = tw.floor().max(1.0);
    let th = th.floor().max(1.0);
    let total_h = rows as f64 * th + (rows as f64 - 1.0) * gap;
    let y0 = ((h - total_h) / 2.0).floor().max(0.0);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let row = i / cols;
        let col = i % cols;
        let in_row = if row == rows - 1 {
            n - cols * (rows - 1)
        } else {
            cols
        };
        let row_w = in_row as f64 * tw + (in_row as f64 - 1.0) * gap;
        let x0 = ((w - row_w) / 2.0).floor().max(0.0);
        out.push(TileRect {
            x: x0 + col as f64 * (tw + gap),
            y: y0 + row as f64 * (th + gap),
            w: tw,
            h: th,
        });
    }
    out
}

/// Place tiles preserving each participant's individual aspect ratio (1–2 participants).
pub fn fit_aspects_layout(aspects: &[f64], w: f64, h: f64, gap: f64) -> Vec<TileRect> {
    if aspects.is_empty() || w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let norm = |a: f64| if a > 0.05 { a } else { 16.0 / 9.0 };
    if aspects.len() == 1 {
        let a = norm(aspects[0]);
        let mut tw = w.min(h * a);
        let mut th = tw / a;
        if th > h {
            th = h;
            tw = th * a;
        }
        return vec![TileRect {
            x: ((w - tw) / 2.0).floor().max(0.0),
            y: ((h - th) / 2.0).floor().max(0.0),
            w: tw.floor().max(1.0),
            h: th.floor().max(1.0),
        }];
    }
    if aspects.len() == 2 {
        let a0 = norm(aspects[0]);
        let a1 = norm(aspects[1]);
        if h * (a0 + a1) + gap <= w {
            let w0 = (h * a0).floor();
            let w1 = (h * a1).floor();
            let x0 = ((w - (w0 + w1 + gap)) / 2.0).floor().max(0.0);
            return vec![
                TileRect {
                    x: x0,
                    y: 0.0,
                    w: w0,
                    h,
                },
                TileRect {
                    x: x0 + w0 + gap,
                    y: 0.0,
                    w: w1,
                    h,
                },
            ];
        }
        if w / a0 + w / a1 + gap <= h {
            let h0 = (w / a0).floor();
            let h1 = (w / a1).floor();
            let y0 = ((h - (h0 + h1 + gap)) / 2.0).floor().max(0.0);
            return vec![
                TileRect {
                    x: 0.0,
                    y: y0,
                    w,
                    h: h0,
                },
                TileRect {
                    x: 0.0,
                    y: y0 + h0 + gap,
                    w,
                    h: h1,
                },
            ];
        }
        let hh = ((w - gap) / (a0 + a1)).floor().max(1.0);
        let w0 = (hh * a0).floor().max(1.0);
        let w1 = (hh * a1).floor().max(1.0);
        let xx = ((w - (w0 + w1 + gap)) / 2.0).floor().max(0.0);
        let yy = ((h - hh) / 2.0).floor().max(0.0);
        return vec![
            TileRect {
                x: xx,
                y: yy,
                w: w0,
                h: hh,
            },
            TileRect {
                x: xx + w0 + gap,
                y: yy,
                w: w1,
                h: hh,
            },
        ];
    }
    let avg = aspects.iter().map(|&a| norm(a)).sum::<f64>() / aspects.len() as f64;
    gallery_layout(aspects.len(), w, h, gap, avg)
}

/// Speaker View: main stage tile + thumbnail strip (right when landscape window, bottom when portrait window).
pub fn speaker_layout(
    others: usize,
    w: f64,
    h: f64,
    gap: f64,
    aspect: f64,
) -> (TileRect, Vec<TileRect>) {
    let full = TileRect {
        x: 0.0,
        y: 0.0,
        w,
        h,
    };
    if others == 0 || w <= 0.0 || h <= 0.0 {
        return (full, Vec::new());
    }
    let wide = w >= h * 1.15;
    let mut strip = Vec::new();
    if wide {
        let strip_w = (w * 0.22).clamp(144.0, 216.0).floor();
        let tile_h = (strip_w / aspect).floor().max(48.0);
        let fit = (((h + gap) / (tile_h + gap)).floor() as usize).max(1);
        let vis = others.min(fit);
        let total_h = vis as f64 * tile_h + (vis as f64 - 1.0) * gap;
        let y0 = ((h - total_h) / 2.0).floor().max(0.0);
        for i in 0..vis {
            strip.push(TileRect {
                x: w - strip_w,
                y: y0 + i as f64 * (tile_h + gap),
                w: strip_w,
                h: tile_h,
            });
        }
        let main = TileRect {
            x: 0.0,
            y: 0.0,
            w: (w - strip_w - gap).max(80.0),
            h,
        };
        (main, strip)
    } else {
        let strip_h = (h * 0.22).clamp(82.0, 126.0).floor();
        let tile_w = (strip_h * aspect).floor().max(64.0);
        let fit = (((w + gap) / (tile_w + gap)).floor() as usize).max(1);
        let vis = others.min(fit);
        let total_w = vis as f64 * tile_w + (vis as f64 - 1.0) * gap;
        let x0 = ((w - total_w) / 2.0).floor().max(0.0);
        for j in 0..vis {
            strip.push(TileRect {
                x: x0 + j as f64 * (tile_w + gap),
                y: h - strip_h,
                w: tile_w,
                h: strip_h,
            });
        }
        let main = TileRect {
            x: 0.0,
            y: 0.0,
            w,
            h: (h - strip_h - gap).max(80.0),
        };
        (main, strip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_contain_preserves_9_16_portrait_without_cropping_or_stretching() {
        let r = fit_contain(720.0, 1280.0, 1280.0, 720.0);
        assert!((r.h - 720.0).abs() < 0.01);
        assert!((r.w - 405.0).abs() < 0.01);
        assert!((r.x - (1280.0 - 405.0) / 2.0).abs() < 0.01);
        assert!((r.y - 0.0).abs() < 0.01);

        let r2 = fit_contain(1280.0, 720.0, 400.0, 800.0);
        assert!((r2.w - 400.0).abs() < 0.01);
        assert!((r2.h - 225.0).abs() < 0.01);
        assert!((r2.y - (800.0 - 225.0) / 2.0).abs() < 0.01);
    }

    #[test]
    fn fit_size_for_video_portrait_and_landscape() {
        let (pw, ph) = fit_size_for_video(240, 426, 1280.0, 780.0);
        assert!(
            (420.0..=500.0).contains(&pw),
            "portrait width expected ~420..500, got {pw}"
        );
        assert!(
            (700.0..=780.0).contains(&ph),
            "portrait height expected ~760, got {ph}"
        );

        let (lw, lh) = fit_size_for_video(1280, 720, 1280.0, 780.0);
        assert_eq!((lw, lh), (860.0, 560.0));
    }

    #[test]
    fn window_size_for_count_scales_cleanly() {
        assert_eq!(window_size_for_count(2, 1400.0, 900.0), (960.0, 560.0));
        assert_eq!(window_size_for_count(4, 1400.0, 900.0), (940.0, 600.0));
        assert_eq!(window_size_for_count(6, 1400.0, 900.0), (980.0, 640.0));
        assert_eq!(window_size_for_count(9, 1400.0, 900.0), (1100.0, 700.0));
        assert_eq!(window_size_for_count(12, 1400.0, 900.0), (1200.0, 760.0));
    }

    #[test]
    fn fit_aspects_preserves_portrait_and_landscape_side_by_side() {
        let rects = fit_aspects_layout(&[9.0 / 16.0, 16.0 / 9.0], 960.0, 540.0, 8.0);
        assert_eq!(rects.len(), 2);
        assert!(rects[0].w < rects[0].h);
        assert!(rects[1].w > rects[1].h);
        assert!(rects[0].x + rects[0].w + 8.0 <= rects[1].x + 0.5);
    }

    #[test]
    fn gallery_and_speaker_layouts_cover_multi_participant_calls() {
        let g = gallery_layout(5, 960.0, 600.0, 8.0, 16.0 / 9.0);
        assert_eq!(g.len(), 5);
        for r in &g {
            assert!(r.w > 100.0 && r.h > 50.0);
        }
        let (main, strip) = speaker_layout(4, 960.0, 600.0, 8.0, 16.0 / 10.0);
        assert!(main.w > 600.0);
        assert!(!strip.is_empty());
        assert!(strip[0].x >= main.w);
    }

    #[test]
    fn dock_label_texts_matches_all_seven_controls_in_order() {
        let en = dock_label_texts(Lang::En);
        assert_eq!(en.len(), 7);
        assert_eq!(
            en,
            [
                "Mic", "Speaker", "Camera", "Screen", "Devices", "Members", "End"
            ]
        );

        let vi = dock_label_texts(Lang::Vi);
        assert_eq!(vi.len(), 7);
        assert_eq!(
            vi,
            [
                "Micro",
                "Loa",
                "Camera",
                "Màn hình",
                "Thiết bị",
                "Thành viên",
                "Kết thúc"
            ]
        );
    }
}
