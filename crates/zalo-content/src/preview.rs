//! Pure media-kind classification, dimensions, rotation, zoom/pan clamping,
//! and preview/full URL selection helpers.

use std::collections::HashMap;

use serde_json::Value;
use zalo_domain::i18n::{Lang, t};

/// Display classification for an attachment or URL.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MediaKind {
    Image,
    Gif,
    Video,
}

const VIDEO_EXTS: &[&str] = &["mp4", "webm", "mov", "m4v", "ogv", "ogg"];
const GIF_EXTS: &[&str] = &["gif"];

/// Extract the lowercase file extension from a URL (stripping query and fragment).
pub fn ext_of(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((base, e)) if !base.is_empty() && e.len() <= 8 => e.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Returns `true` when the URL ends with a known video extension.
pub fn is_video_url(url: &str) -> bool {
    let e = ext_of(url);
    VIDEO_EXTS.iter().any(|x| *x == e)
}

/// Returns `true` when the URL ends with `.gif`.
pub fn is_gif_url(url: &str) -> bool {
    let e = ext_of(url);
    GIF_EXTS.iter().any(|x| *x == e)
}

impl MediaKind {
    /// Classify media from an optional kind hint and URL extension.
    pub fn from(kind_hint: &str, url: &str) -> Self {
        match kind_hint {
            "video" => return Self::Video,
            "gif" => return Self::Gif,
            "image" | "photo" => return Self::Image,
            _ => {}
        }
        if is_video_url(url) {
            return Self::Video;
        }
        if is_gif_url(url) {
            return Self::Gif;
        }
        Self::Image
    }

    /// Localized label for badge/fallback (`vi` / `en`).
    pub const fn label_with_lang(self, lang: Lang) -> &'static str {
        match self {
            MediaKind::Image => t(lang, "Ảnh", "Photo"),
            MediaKind::Gif => "GIF",
            MediaKind::Video => "Video",
        }
    }
}

/// Returns `true` for video-backed Zalo GIFs (`chat.gif` with `.mp4`/`.webm` `href`).
pub fn gif_as_video(kind_hint: &str, href: &str) -> bool {
    kind_hint == "gif" && is_video_url(href)
}

/// Read `(width, height)` declared in raw content JSON (`params.thumb_width|thumb_height`
/// then `params.width|height`), supporting `params` as either object or JSON string.
pub fn media_dims(raw: &str) -> Option<(u32, u32)> {
    let v: Value = serde_json::from_str(raw.trim()).ok()?;
    let params = match v.get("params") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok()?,
        Some(p @ Value::Object(_)) => p.clone(),
        _ => v.clone(),
    };
    let num = |key: &str| -> Option<f64> {
        params.get(key).and_then(|x| match x {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        })
    };
    let (w, h) = match (
        num("thumb_width").or(num("width")),
        num("thumb_height").or(num("height")),
    ) {
        (Some(w), Some(h)) => (w, h),
        _ => return None,
    };
    if w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() {
        Some((w as u32, h as u32))
    } else {
        None
    }
}

/// CSS `aspect-ratio` string for an image frame, swapping width/height on 90°/270° rotation.
pub fn ratio_css(dims: Option<(u32, u32)>, rot: u32) -> String {
    match dims {
        Some((w, h)) if w > 0 && h > 0 => {
            if rot_flipped(rot) {
                format!("{h} / {w}")
            } else {
                format!("{w} / {h}")
            }
        }
        _ => "4 / 3".to_string(),
    }
}

/// Clockwise rotation step in degrees.
pub const ROT_STEP: u32 = 90;

/// Normalize rotation angle into `0..360`.
pub fn norm_deg(deg: i64) -> u32 {
    deg.rem_euclid(360) as u32
}

/// Rotate by `steps` increments of [`ROT_STEP`] degrees.
pub fn add_deg(cur: u32, steps: i64) -> u32 {
    norm_deg(cur as i64 + steps * ROT_STEP as i64)
}

/// Returns `true` when rotation swaps frame dimensions (90° or 270°).
pub fn rot_flipped(deg: u32) -> bool {
    !norm_deg(deg as i64).is_multiple_of(180)
}

/// Read saved rotation angle for a media key (`0` when unrotated).
pub fn rot_get(map: &HashMap<String, u32>, key: &str) -> u32 {
    if key.is_empty() {
        return 0;
    }
    map.get(key).copied().unwrap_or(0)
}

/// Store rotation angle for a media key, removing the entry when normalized to `0`.
pub fn rot_set(map: &mut HashMap<String, u32>, key: &str, deg: u32) {
    if key.is_empty() {
        return;
    }
    let n = norm_deg(deg as i64);
    if n == 0 {
        map.remove(key);
    } else {
        map.insert(key.to_string(), n);
    }
}

/// Minimum lightbox zoom factor.
pub const ZOOM_MIN: f64 = 0.5;
/// Maximum lightbox zoom factor.
pub const ZOOM_MAX: f64 = 6.0;
/// Maximum lightbox pan translation offset (`±800px`).
pub const PAN_LIMIT: f64 = 800.0;

/// Multiply zoom by `factor`, rounded to 2 decimals and clamped to `[ZOOM_MIN, ZOOM_MAX]`.
pub fn zoom_step(cur: f64, factor: f64) -> f64 {
    let next = (cur * factor * 100.0).round() / 100.0;
    next.clamp(ZOOM_MIN, ZOOM_MAX)
}

/// Clamp one pan axis within `±PAN_LIMIT`.
pub fn clamp_pan(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    v.clamp(-PAN_LIMIT, PAN_LIMIT)
}

/// Returns `true` when zoom is at or below neutral (`1.0`).
pub fn pan_reset_at_neutral(zoom: f64) -> bool {
    zoom <= 1.0 + f64::EPSILON
}

/// Resolved preview and full-resolution sources for a bubble and lightbox.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct MediaSrc {
    pub preview: String,
    pub full: String,
    pub video: bool,
    pub poster: String,
}

fn first_non_empty(items: &[&str]) -> String {
    items
        .iter()
        .find(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Resolve display and lightbox URLs for an attachment.
pub fn media_src(kind_hint: &str, thumb: &str, url: &str, href: &str) -> MediaSrc {
    let kind = MediaKind::from(kind_hint, if url.is_empty() { href } else { url });

    if kind == MediaKind::Video || gif_as_video(kind_hint, href) {
        let full = first_non_empty(&[href, url]);
        let playable = !full.is_empty() && is_video_url(&full);
        return MediaSrc {
            preview: if playable {
                full.clone()
            } else {
                first_non_empty(&[thumb, url])
            },
            full,
            video: playable,
            poster: first_non_empty(&[thumb, url]),
        };
    }

    if kind == MediaKind::Gif {
        let animated = first_non_empty(&[
            if is_gif_url(url) { url } else { "" },
            if is_gif_url(href) { href } else { "" },
        ]);
        let preview = if animated.is_empty() {
            first_non_empty(&[url, thumb, href])
        } else {
            animated
        };
        let full = if is_gif_url(href) {
            href.to_string()
        } else {
            preview.clone()
        };
        return MediaSrc {
            preview,
            full,
            video: false,
            poster: String::new(),
        };
    }

    let preview = first_non_empty(&[thumb, url, href]);
    let full = first_non_empty(&[href, url, thumb]);
    MediaSrc {
        preview,
        full,
        video: false,
        poster: String::new(),
    }
}

/// Suggested filename for saving an attachment.
pub fn file_name_hint(kind_hint: &str, title: &str, url: &str) -> String {
    let t = title.trim();
    let title_ext = ext_of(t);
    let url_ext = ext_of(url);
    if !t.is_empty() && !title_ext.is_empty() && (url_ext.is_empty() || title_ext == url_ext) {
        return t.to_string();
    }
    let path = url.split(['?', '#']).next().unwrap_or(url);
    if let Some(name) = path.rsplit('/').next()
        && !name.is_empty()
        && !ext_of(name).is_empty()
    {
        return name.to_string();
    }
    match MediaKind::from(kind_hint, url) {
        MediaKind::Video => "video.mp4".into(),
        MediaKind::Gif => "anh-dong.gif".into(),
        _ if kind_hint.contains("file") => "te-p-dinh-kem".into(),
        _ => "anh.png".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_maps_from_hint_and_ext() {
        assert_eq!(MediaKind::from("video", ""), MediaKind::Video);
        assert_eq!(MediaKind::from("gif", ""), MediaKind::Gif);
        assert_eq!(MediaKind::from("image", "x.mp4"), MediaKind::Image);
        assert_eq!(MediaKind::from("", "a/b.MP4?dl=1"), MediaKind::Video);
        assert_eq!(MediaKind::from("", "a/b.webm#t=3"), MediaKind::Video);
        assert_eq!(MediaKind::from("", "a/b.gif"), MediaKind::Gif);
        assert_eq!(MediaKind::from("", "a/b.png"), MediaKind::Image);
        assert_eq!(MediaKind::from("chat.photo", "x"), MediaKind::Image);
        assert_eq!(MediaKind::Image.label_with_lang(Lang::Vi), "Ảnh");
        assert_eq!(MediaKind::Image.label_with_lang(Lang::En), "Photo");
        assert_eq!(MediaKind::Gif.label_with_lang(Lang::En), "GIF");
        assert_eq!(MediaKind::Video.label_with_lang(Lang::En), "Video");
    }

    #[test]
    fn ext_of_strips_query_and_fragment() {
        assert_eq!(ext_of("https://z/ab.jxl?v=1"), "jxl");
        assert_eq!(ext_of("https://z/ab.MP4#t=2"), "mp4");
        assert_eq!(ext_of("https://z/khong-duoi"), "");
        assert_eq!(ext_of("https://z/thumb.p?v=1"), "p");
    }

    #[test]
    fn gif_as_video_only_for_mp4_webm_href() {
        assert!(gif_as_video("gif", "https://x/g.mp4"));
        assert!(gif_as_video("gif", "https://x/g.webm"));
        assert!(!gif_as_video("gif", "https://x/g.gif"));
        assert!(!gif_as_video("photo", "https://x/g.mp4"));
    }

    #[test]
    fn media_dims_reads_params_string_and_object() {
        let raw = r#"{"thumb":"https://t","params":"{\"thumb_width\":1280,\"thumb_height\":720}"}"#;
        assert_eq!(media_dims(raw), Some((1280, 720)));

        let raw = r#"{"width":800,"height":600}"#;
        assert_eq!(media_dims(raw), Some((800, 600)));

        let raw = r#"{"params":{"thumb_width":320,"thumb_height":240,"width":1920,"height":1080}}"#;
        assert_eq!(media_dims(raw), Some((320, 240)));

        assert_eq!(media_dims("{}"), None);
        assert_eq!(media_dims(r#"{"params":"not json"}"#), None);
        assert_eq!(media_dims(r#"{"width":0,"height":100}"#), None);
        assert_eq!(media_dims("not json"), None);
    }

    #[test]
    fn ratio_css_flips_on_quarter_turns() {
        let dims = Some((1280, 720));
        assert_eq!(ratio_css(dims, 0), "1280 / 720");
        assert_eq!(ratio_css(dims, 90), "720 / 1280");
        assert_eq!(ratio_css(dims, 180), "1280 / 720");
        assert_eq!(ratio_css(dims, 270), "720 / 1280");
        assert_eq!(ratio_css(None, 0), "4 / 3");
        assert_eq!(ratio_css(None, 90), "4 / 3");
    }

    #[test]
    fn norm_deg_and_add_deg_wrap() {
        assert_eq!(norm_deg(-90), 270);
        assert_eq!(norm_deg(450), 90);
        assert_eq!(add_deg(270, 1), 0);
        assert_eq!(add_deg(350, 2), 170);
        assert_eq!(add_deg(90, -1), 0);
        assert!(rot_flipped(90));
        assert!(rot_flipped(270));
        assert!(!rot_flipped(0));
        assert!(!rot_flipped(180));
    }

    #[test]
    fn rot_map_get_set_and_zero_eviction() {
        let mut m: HashMap<String, u32> = HashMap::new();
        rot_set(&mut m, "https://x/a.png", 90);
        assert_eq!(rot_get(&m, "https://x/a.png"), 90);
        rot_set(&mut m, "https://x/a.png", 450);
        assert_eq!(rot_get(&m, "https://x/a.png"), 90);
        rot_set(&mut m, "https://x/a.png", 0);
        assert!(m.is_empty());
        rot_set(&mut m, "", 90);
        assert!(m.is_empty());
        assert_eq!(rot_get(&m, ""), 0);
    }

    #[test]
    fn zoom_step_clamps_and_rounds() {
        assert_eq!(zoom_step(1.0, 1.25), 1.25);
        assert_eq!(zoom_step(5.5, 1.25), 6.0);
        assert_eq!(zoom_step(0.55, 0.8), ZOOM_MIN);
        assert_eq!(zoom_step(1.0, 0.8), 0.8);
        assert_eq!(zoom_step(1.1111, 1.0), 1.11);
    }

    #[test]
    fn pan_clamp_and_neutral() {
        assert_eq!(clamp_pan(1_234.0), PAN_LIMIT);
        assert_eq!(clamp_pan(-1_234.0), -PAN_LIMIT);
        assert_eq!(clamp_pan(f64::INFINITY), 0.0);
        assert!(pan_reset_at_neutral(1.0));
        assert!(pan_reset_at_neutral(0.5));
        assert!(!pan_reset_at_neutral(1.25));
    }

    #[test]
    fn media_src_image_uses_thumb_and_href() {
        let s = media_src(
            "image",
            "https://z/thumb.jxl",
            "https://z/thumb.jxl",
            "https://z/full.jxl",
        );
        assert_eq!(s.preview, "https://z/thumb.jxl");
        assert_eq!(s.full, "https://z/full.jxl");
        assert!(!s.video);
        assert!(s.poster.is_empty());

        let s = media_src("image", "https://z/thumb.jxl", "https://z/thumb.jxl", "");
        assert_eq!(s.full, "https://z/thumb.jxl");

        let s = media_src("image", "", "https://z/a.png", "");
        assert_eq!(s.preview, "https://z/a.png");
    }

    #[test]
    fn media_src_gif_prefers_gif_over_p_thumb() {
        let s = media_src("gif", "https://z/t.p", "https://z/a.gif", "https://z/a.gif");
        assert_eq!(s.preview, "https://z/a.gif");
        assert_eq!(s.full, "https://z/a.gif");
        assert!(!s.video);

        let s = media_src("gif", "https://z/t.p", "https://z/t.p", "");
        assert_eq!(s.preview, "https://z/t.p");
    }

    #[test]
    fn media_src_video_and_video_backed_gif() {
        let s = media_src(
            "gif",
            "https://z/poster.jxl",
            "https://z/poster.jxl",
            "https://z/g.mp4",
        );
        assert!(s.video);
        assert_eq!(s.preview, "https://z/g.mp4");
        assert_eq!(s.full, "https://z/g.mp4");
        assert_eq!(s.poster, "https://z/poster.jxl");

        let s = media_src(
            "video",
            "https://z/poster.jxl",
            "https://z/poster.jxl",
            "https://z/v.mp4",
        );
        assert!(s.video);
        assert_eq!(s.full, "https://z/v.mp4");
        assert_eq!(s.poster, "https://z/poster.jxl");

        let s = media_src("video", "https://z/poster.jxl", "https://z/poster.jxl", "");
        assert!(!s.video);
        assert_eq!(s.full, "https://z/poster.jxl");
    }

    #[test]
    fn file_name_hint_prefers_titled_extension_then_url() {
        assert_eq!(
            file_name_hint("file", "bao cao.pdf", "https://sf/bao%20cao.pdf"),
            "bao cao.pdf"
        );
        assert_eq!(
            file_name_hint("image", "ẢNH KHÔNG ĐUÔI", "https://z/xyz.png?v=1"),
            "xyz.png"
        );
        assert_eq!(file_name_hint("video", "", ""), "video.mp4");
        assert_eq!(file_name_hint("gif", "", ""), "anh-dong.gif");
        assert_eq!(file_name_hint("", "", ""), "anh.png");
        assert_eq!(file_name_hint("file", "khong duoi", ""), "te-p-dinh-kem");
    }
}
