//! System tray integration (`StatusNotifierItem` via `ksni` on Linux, `Shell_NotifyIconW` on Windows)
//! with pixel-baked unread badge.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use tokio::sync::Notify;
use zalo_domain::events::SystemEvent;
use zalo_domain::i18n::Lang;
use zalo_domain::model::settings::ShellSettings;

pub const TRAY_TITLE: &str = "Zaly";
pub const TRAY_ICON_SIZE: usize = 32;
pub const WINDOW_ICON_SIZE: usize = 64;
pub const MENU_ECHO_GRACE_MS: i64 = 800;

const ORDERING: Ordering = Ordering::SeqCst;

/// Callback invoked when the user activates the tray icon or a tray menu item.
pub type TrayEventSink = Arc<dyn Fn(SystemEvent) + Send + Sync>;

/// High-level shell action emitted by tray/notification handlers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellAction {
    Open,
    Toggle,
    OpenThread(String),
    OpenMessages,
    OpenSync,
    OpenSettings,
    Quit,
}

/// Shared instance-owned tray state (eliminates global statics).
#[derive(Debug)]
pub struct TrayState {
    pub(crate) unread: Arc<AtomicI64>,
    pub(crate) badge_dirty: AtomicBool,
    pub(crate) menu_dirty: AtomicBool,
    pub(crate) notify: Notify,
    pub(crate) focused: AtomicBool,
    pub(crate) alive: AtomicBool,
    pub(crate) installed_ms: AtomicI64,
    pub(crate) quitting: Arc<AtomicBool>,
    pub(crate) settings: Arc<Mutex<ShellSettings>>,
}

impl TrayState {
    pub fn new(
        unread: Arc<AtomicI64>,
        quitting: Arc<AtomicBool>,
        settings: Arc<Mutex<ShellSettings>>,
    ) -> Self {
        Self {
            unread,
            badge_dirty: AtomicBool::new(true),
            menu_dirty: AtomicBool::new(false),
            notify: Notify::new(),
            focused: AtomicBool::new(true),
            alive: AtomicBool::new(false),
            installed_ms: AtomicI64::new(0),
            quitting,
            settings,
        }
    }

    pub fn note_installed(&self) {
        self.installed_ms.store(unix_ms(), ORDERING);
    }

    pub fn menu_event_is_echo(&self, now_ms: i64) -> bool {
        let t0 = self.installed_ms.load(ORDERING);
        if t0 <= 0 {
            return false;
        }
        now_ms.saturating_sub(t0) < MENU_ECHO_GRACE_MS
    }

    pub fn set_unread(&self, total: i64) {
        let clamped = total.max(0);
        if self.unread.swap(clamped, ORDERING) != clamped {
            self.badge_dirty.store(true, ORDERING);
            self.notify.notify_one();
        }
    }

    pub fn unread_total(&self) -> i64 {
        self.unread.load(ORDERING)
    }

    pub fn request_rebuild_menu(&self) {
        self.menu_dirty.store(true, ORDERING);
        self.notify.notify_one();
    }

    pub fn set_window_focused(&self, focused: bool) {
        self.focused.store(focused, ORDERING);
    }

    pub fn window_focused(&self) -> bool {
        self.focused.load(ORDERING)
    }

    pub fn tray_available(&self) -> bool {
        self.alive.load(ORDERING)
    }

    pub fn mark_quitting(&self) {
        self.quitting.store(true, ORDERING);
    }

    pub fn is_quitting(&self) -> bool {
        self.quitting.load(ORDERING)
    }

    pub fn lang(&self) -> Lang {
        self.settings
            .lock()
            .map(|s| Lang::from_code(&s.lang))
            .unwrap_or_default()
    }
}

/// Handle to an instance-owned system tray controller.
#[derive(Clone, Debug)]
pub struct TrayHandle {
    state: Arc<TrayState>,
}

impl TrayHandle {
    pub fn new(
        unread: Arc<AtomicI64>,
        quitting: Arc<AtomicBool>,
        settings: Arc<Mutex<ShellSettings>>,
    ) -> Self {
        Self {
            state: Arc::new(TrayState::new(unread, quitting, settings)),
        }
    }

    /// Install the OS tray icon and background update loop.
    pub fn install(&self, emit: TrayEventSink) {
        let state = Arc::clone(&self.state);
        #[cfg(target_os = "linux")]
        linux::install(state, emit);
        #[cfg(target_os = "windows")]
        windows::install(state, emit);
        #[cfg(target_os = "macos")]
        macos::install(state, emit);
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        let _ = (state, emit);
    }

    pub fn set_unread(&self, total: i64) {
        self.state.set_unread(total);
    }

    pub fn unread_total(&self) -> i64 {
        self.state.unread_total()
    }

    pub fn request_rebuild_menu(&self) {
        self.state.request_rebuild_menu();
    }

    pub fn set_window_focused(&self, focused: bool) {
        self.state.set_window_focused(focused);
    }

    pub fn window_focused(&self) -> bool {
        self.state.window_focused()
    }

    pub fn tray_available(&self) -> bool {
        self.state.tray_available()
    }

    pub fn menu_event_is_echo(&self, now_ms: i64) -> bool {
        self.state.menu_event_is_echo(now_ms)
    }

    pub fn state(&self) -> &Arc<TrayState> {
        &self.state
    }
}

pub(crate) fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn badge_label(count: i64) -> String {
    if count <= 0 {
        String::new()
    } else if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    }
}

pub fn window_title(count: i64) -> String {
    if count <= 0 {
        TRAY_TITLE.to_string()
    } else {
        format!("({count}) {TRAY_TITLE}")
    }
}

fn glyph(ch: char) -> Option<[u8; 5]> {
    #[rustfmt::skip]
    const TABLE: [(char, [u8; 5]); 11] = [
        ('0', [0b111, 0b101, 0b101, 0b101, 0b111]),
        ('1', [0b010, 0b110, 0b010, 0b010, 0b111]),
        ('2', [0b111, 0b001, 0b111, 0b100, 0b111]),
        ('3', [0b111, 0b001, 0b111, 0b001, 0b111]),
        ('4', [0b101, 0b101, 0b111, 0b001, 0b001]),
        ('5', [0b111, 0b100, 0b111, 0b001, 0b111]),
        ('6', [0b111, 0b100, 0b111, 0b101, 0b111]),
        ('7', [0b111, 0b001, 0b010, 0b010, 0b010]),
        ('8', [0b111, 0b101, 0b111, 0b101, 0b111]),
        ('9', [0b111, 0b101, 0b111, 0b001, 0b111]),
        ('+', [0b000, 0b010, 0b111, 0b010, 0b000]),
    ];
    TABLE.iter().find(|(c, _)| *c == ch).map(|(_, g)| *g)
}

#[inline]
fn blend_pixel(buf: &mut [u8], size: usize, x: usize, y: usize, rgba: [u8; 4]) {
    if x >= size || y >= size {
        return;
    }
    let i = (y * size + x) * 4;
    if i + 3 >= buf.len() {
        return;
    }
    let sa = rgba[3] as u32;
    if sa == 0 {
        return;
    }
    let (sr, sg, sb) = (rgba[0] as u32, rgba[1] as u32, rgba[2] as u32);
    let (dr, dg, db, da) = (
        buf[i] as u32,
        buf[i + 1] as u32,
        buf[i + 2] as u32,
        buf[i + 3] as u32,
    );
    let out_a = sa + da * (255 - sa) / 255;
    if out_a == 0 {
        return;
    }
    let mix = |c: u32, d: u32| -> u8 {
        ((c * sa * 255 + d * da * (255 - sa)) / (255 * out_a)).clamp(0, 255) as u8
    };
    buf[i] = mix(sr, dr);
    buf[i + 1] = mix(sg, dg);
    buf[i + 2] = mix(sb, db);
    buf[i + 3] = out_a.clamp(0, 255) as u8;
}

/// Composite an unread count badge onto an `size x size` RGBA8 icon buffer.
pub fn bake_badge(rgba: &mut [u8], size: usize, label: &str) {
    if label.is_empty() || rgba.len() < size * size * 4 || size == 0 {
        return;
    }
    let chars: Vec<char> = label.chars().collect();
    let scale = if size >= 64 { 2.0 } else { 1.0 };
    let half_span = match chars.len() {
        1 => 0.0,
        2 => 2.0 * scale,
        _ => 4.0 * scale,
    };
    let border_width = 1.2 * scale;
    let zalo_radius = 6.5 * scale;
    let fit_radius =
        ((size as f64 - 2.0 - 2.0 * half_span - border_width.ceil() - 1.0) / 2.0).max(2.0);
    let badge_radius = zalo_radius.min(fit_radius);
    let cx = size as f64 - badge_radius - half_span - border_width.ceil();
    let cy = badge_radius + border_width.floor();

    let min_y = (cy - badge_radius - border_width - 1.0).max(0.0) as usize;
    let max_y = (cy + badge_radius + border_width + 2.0).min(size as f64) as usize;
    let min_x = (cx - half_span - badge_radius - border_width - 1.0).max(0.0) as usize;
    let max_x = (cx + half_span + badge_radius + border_width + 2.0).min(size as f64) as usize;

    for y in min_y..max_y {
        for x in min_x..max_x {
            let clamped_x = (cx - half_span).max((x as f64).min(cx + half_span));
            let dist = ((x as f64 - clamped_x).powi(2) + (y as f64 - cy).powi(2)).sqrt();
            if dist > badge_radius + border_width + 0.6 {
                continue;
            }
            if dist <= badge_radius - 0.5 {
                blend_pixel(rgba, size, x, y, [239, 56, 56, 255]);
            } else if dist <= badge_radius + 0.5 {
                let t = (dist - (badge_radius - 0.5)) / 1.0;
                let mixv = |a: f64, b: f64| (a * (1.0 - t) + b * t).round() as u8;
                blend_pixel(
                    rgba,
                    size,
                    x,
                    y,
                    [
                        mixv(239.0, 255.0),
                        mixv(56.0, 255.0),
                        mixv(56.0, 255.0),
                        255,
                    ],
                );
            } else {
                let edge_a =
                    ((badge_radius + border_width + 0.6 - dist) * 220.0).clamp(0.0, 255.0) as u8;
                blend_pixel(rgba, size, x, y, [255, 255, 255, edge_a]);
            }
        }
    }

    let glyph_w = (3.0 * scale) as usize;
    let glyph_h = (5.0 * scale) as usize;
    let gap = scale as usize;
    let total_w = chars.len() * glyph_w + (chars.len() - 1) * gap;
    let mut start_x = (cx - total_w as f64 / 2.0).round() as i64;
    let start_y = (cy - glyph_h as f64 / 2.0).round() as i64;
    let glyph_lo = 1i64;
    let glyph_hi = size as i64 - total_w as i64 - 1;
    if glyph_hi >= glyph_lo {
        start_x = start_x.clamp(glyph_lo, glyph_hi);
    }

    for ch in &chars {
        if let Some(rows) = glyph(*ch) {
            for (ry, row) in rows.into_iter().enumerate() {
                for rx in 0..3usize {
                    if (row >> (2 - rx)) & 1 == 0 {
                        continue;
                    }
                    let sx = scale as usize;
                    for py in 0..sx {
                        for px in 0..sx {
                            let x = start_x + (rx * sx + px) as i64;
                            let y = start_y + (ry * sx + py) as i64;
                            if x < 0 || y < 0 {
                                continue;
                            }
                            blend_pixel(rgba, size, x as usize, y as usize, [255, 255, 255, 255]);
                        }
                    }
                }
            }
        }
        start_x += (glyph_w + gap) as i64;
    }
}

/// Compute crisp physical tray icon dimension (pixels) for a display scale factor (`1.0..=3.0`).
pub fn tray_icon_size_for_scale(scale: f64) -> usize {
    let s = if scale.is_finite() {
        scale.clamp(1.0, 3.0)
    } else {
        1.0
    };
    ((TRAY_ICON_SIZE as f64) * s).round().clamp(16.0, 128.0) as usize
}

/// Decode and resize the embedded Zaly logo into an `size x size` RGBA8 pixel buffer.
pub fn base_icon_rgba(size: usize) -> Option<(Vec<u8>, usize)> {
    let img = image::load_from_memory(zaly_assets::branding::LOGO_PNG)
        .ok()?
        .to_rgba8();
    let resized = image::imageops::resize(
        &img,
        size as u32,
        size as u32,
        image::imageops::FilterType::Triangle,
    );
    Some((resized.into_raw(), size))
}

/// Decode and resize the embedded Zaly logo scaled for `dpi_scale` (`1.0`, `1.5`, `2.0`, etc.).
pub fn base_icon_rgba_for_scale(dpi_scale: f64) -> Option<(Vec<u8>, usize)> {
    base_icon_rgba(tray_icon_size_for_scale(dpi_scale))
}

/// Convert RGBA to premultiplied-alpha BGRA for 32bpp `CreateDIBSection` on Win32.
pub fn rgba_to_premultiplied_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        let a = px[3] as u32;
        let pm = |c: u8| ((c as u32 * a + 127) / 255) as u8;
        bgra.push(pm(px[2]));
        bgra.push(pm(px[1]));
        bgra.push(pm(px[0]));
        bgra.push(px[3]);
    }
    bgra
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_handle() -> TrayHandle {
        TrayHandle::new(
            Arc::new(AtomicI64::new(0)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(ShellSettings::default())),
        )
    }

    #[test]
    fn badge_label_format() {
        assert_eq!(badge_label(0), "");
        assert_eq!(badge_label(-5), "");
        assert_eq!(badge_label(1), "1");
        assert_eq!(badge_label(99), "99");
        assert_eq!(badge_label(100), "99+");
        assert_eq!(badge_label(i64::MAX), "99+");
    }

    #[test]
    fn window_title_with_badge() {
        assert_eq!(window_title(0), "Zaly");
        assert_eq!(window_title(3), "(3) Zaly");
    }

    fn blank(size: usize) -> Vec<u8> {
        vec![0u8; size * size * 4]
    }

    #[test]
    fn bake_empty_label_is_noop() {
        let mut a = blank(32);
        let b = a.clone();
        bake_badge(&mut a, 32, "");
        assert_eq!(a, b);
    }

    #[test]
    fn bake_draws_pill_and_glyphs() {
        for (size, label) in [(32usize, "5"), (32, "12"), (32, "99+"), (64, "7")] {
            let mut px = blank(size);
            bake_badge(&mut px, size, label);
            let red = px
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] > 200 && p[0] > 150 && p[1] < 120 && p[2] < 120)
                .count();
            assert!(red > 30, "size={size} label={label}: red={red}");
            let white = px
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] > 250 && p[1] > 250 && p[2] > 250 && p[3] == 255)
                .count();
            assert!(white > 5, "size={size} label={label}: white={white}");
            let corner = ((size - 2) * size + 2) * 4;
            assert_eq!(&px[corner..corner + 4], &[0, 0, 0, 0]);
            assert_eq!(px.len(), size * size * 4);
        }
    }

    #[test]
    fn bake_rejects_undersized_buffer() {
        let mut tiny = vec![0u8; 16];
        bake_badge(&mut tiny, 32, "9");
        assert!(tiny.iter().all(|&b| b == 0));
    }

    #[test]
    fn bake_layout_all_sizes_not_clipped() {
        fn is_red(p: &[u8]) -> bool {
            p[3] > 200 && p[0] > 180 && p[1] < 120 && p[2] < 120
        }
        for size in [16usize, 32, 48, 64, 128] {
            let scale_px = if size >= 64 { 2 } else { 1 };
            for label in ["1", "12", "99+"] {
                let mut px = blank(size);
                bake_badge(&mut px, size, label);
                assert_eq!(px.len(), size * size * 4);

                let at = |x: usize, y: usize| &px[(y * size + x) * 4..(y * size + x) * 4 + 4];
                for k in 0..size {
                    assert!(!is_red(at(k, 0)), "size={size} label={label}: clipped top");
                    assert!(
                        !is_red(at(k, size - 1)),
                        "size={size} label={label}: clipped bottom"
                    );
                    assert!(!is_red(at(0, k)), "size={size} label={label}: clipped left");
                    assert!(
                        !is_red(at(size - 1, k)),
                        "size={size} label={label}: clipped right"
                    );
                }

                let red = px
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| is_red(p.as_slice()))
                    .count();
                assert!(
                    red * 64 > size * size,
                    "size={size} label={label}: red={red} too small"
                );

                let bits: usize = label
                    .chars()
                    .map(|c| {
                        glyph(c)
                            .unwrap()
                            .iter()
                            .map(|r| r.count_ones() as usize)
                            .sum::<usize>()
                    })
                    .sum();
                let white = px
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| p[0] > 250 && p[1] > 250 && p[2] > 250 && p[3] == 255)
                    .count();
                let expect = bits * scale_px * scale_px;
                assert!(
                    white >= expect,
                    "size={size} label={label}: white={white} < {expect}"
                );
            }
        }
    }

    #[test]
    fn bake_pill_position_upper_right() {
        for size in [32usize, 64, 128] {
            for label in ["5", "12"] {
                let mut px = blank(size);
                bake_badge(&mut px, size, label);
                let mut sx = 0f64;
                let mut sy = 0f64;
                let mut n = 0f64;
                for (i, p) in px.as_chunks::<4>().0.iter().enumerate() {
                    if p[3] > 200 && p[0] > 180 && p[1] < 120 && p[2] < 120 {
                        sx += (i % size) as f64;
                        sy += (i / size) as f64;
                        n += 1.0;
                    }
                }
                assert!(n > 0.0, "size={size} label={label}: no red pixels");
                let (mx, my) = (sx / n, sy / n);
                assert!(
                    mx > size as f64 * 0.55 && my < size as f64 * 0.42,
                    "size={size} label={label}: badge center ({mx},{my}) not upper-right"
                );
            }
        }
    }

    #[test]
    fn bake_keeps_base_pixels_outside_badge() {
        for size in [16usize, 32, 48, 64, 128] {
            for label in ["1", "12", "99+"] {
                let mut px = vec![10u8, 20, 30, 255]
                    .into_iter()
                    .cycle()
                    .take(size * size * 4)
                    .collect::<Vec<u8>>();
                bake_badge(&mut px, size, label);
                let corner = ((size - 2) * size + 2) * 4;
                assert_eq!(&px[corner..corner + 4], &[10, 20, 30, 255]);
                assert_eq!(px.len(), size * size * 4);
            }
        }
    }

    #[test]
    fn base_icon_sizes_and_badge_bake() {
        for size in [TRAY_ICON_SIZE, WINDOW_ICON_SIZE, 128] {
            let (rgba, s) = base_icon_rgba(size).expect("decode zaly.png");
            assert_eq!(s, size);
            assert_eq!(rgba.len(), size * size * 4);
            assert!(rgba.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
            let mut baked = rgba;
            bake_badge(&mut baked, size, "5");
            let red = baked
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] == 255 && p[0] > 180 && p[1] < 120 && p[2] < 120)
                .count();
            assert!(red > 0);
            let bgra = rgba_to_premultiplied_bgra(&baked);
            assert_eq!(bgra.len(), size * size * 4);
        }
    }

    #[test]
    fn glyphs_cover_all_label_chars() {
        for ch in "0123456789+".chars() {
            assert!(glyph(ch).is_some(), "missing glyph {ch}");
        }
        assert!(glyph('x').is_none());
    }

    #[test]
    fn unread_roundtrip_clamps_negative() {
        let tray = fresh_handle();
        tray.set_unread(4);
        assert_eq!(tray.unread_total(), 4);
        tray.set_unread(-1);
        assert_eq!(tray.unread_total(), 0);
        tray.set_unread(0);
    }

    #[test]
    fn tray_unavailable_before_install() {
        let tray = fresh_handle();
        assert!(!tray.tray_available());
    }

    #[test]
    fn menu_echo_gate_not_armed_before_install() {
        let tray = fresh_handle();
        assert!(!tray.menu_event_is_echo(0));
        assert!(!tray.menu_event_is_echo(i64::MAX / 2));
    }

    #[test]
    fn tray_icon_size_scales_across_dpi() {
        assert_eq!(tray_icon_size_for_scale(1.0), 32);
        assert_eq!(tray_icon_size_for_scale(1.5), 48);
        assert_eq!(tray_icon_size_for_scale(2.0), 64);
        assert_eq!(tray_icon_size_for_scale(f64::NAN), 32);
    }
}
