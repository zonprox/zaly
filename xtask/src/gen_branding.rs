//! Pure-Rust generator for Zaly's 3D glassmorphism branding assets (`cargo xtask gen-branding`).
//!
//! Emits the authoritative `Hex-Prism Signal Z` vector marks and deterministic raster
//! derivatives (`zaly.png` 1024x1024, multi-size `zaly.ico`, and Light/Dark frameless UI
//! mark PNGs) using `usvg`, `resvg`, and `image`.

use std::fs;
use std::io::Cursor;

use anyhow::{Context, Result, bail};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ColorType, ImageEncoder};

use crate::workspace;

const APP_ICON_SIZE: u32 = 1024;
const UI_MARK_SIZE: u32 = 256;
const ICO_SIZES: &[u32] = &[16, 24, 32, 48, 64, 128, 256];

/// Continuous Apple-style superellipse (`p = 4.5`, 1000x1000 centered in 1024x1024).
const SQUIRCLE_OUTER_PATH: &str = "M422.0 12.0 L602.0 12.0 \
C766.0 12.0 874.6 17.4 940.6 83.4 C1006.6 149.4 1012.0 258.0 1012.0 422.0 \
L1012.0 602.0 \
C1012.0 766.0 1006.6 874.6 940.6 940.6 C874.6 1006.6 766.0 1012.0 602.0 1012.0 \
L422.0 1012.0 \
C258.0 1012.0 149.4 1006.6 83.4 940.6 C17.4 874.6 12.0 766.0 12.0 602.0 \
L12.0 422.0 \
C12.0 258.0 17.4 149.4 83.4 83.4 C149.4 17.4 258.0 12.0 422.0 12.0 Z";

/// Inset squircle path (`986x986` centered in 1024x1024) for the crisp glass specular rim.
const SQUIRCLE_RIM_PATH: &str = "M423.3 19.0 L600.7 19.0 \
C762.4 19.0 869.5 24.3 934.6 89.4 C999.7 154.5 1005.0 261.6 1005.0 423.3 \
L1005.0 600.7 \
C1005.0 762.4 999.7 869.5 934.6 934.6 C869.5 999.7 762.4 1005.0 600.7 1005.0 \
L423.3 1005.0 \
C261.6 1005.0 154.5 999.7 89.4 934.6 C24.3 869.5 19.0 762.4 19.0 600.7 \
L19.0 423.3 \
C19.0 261.6 24.3 154.5 89.4 89.4 C154.5 24.3 261.6 19.0 423.3 19.0 Z";

/// Cobalt-crystal 3D glassmorphism color palette.
#[derive(Clone, Copy)]
struct CrystalPalette {
    rim: &'static str,
    brand: &'static str,
    brand_deep: &'static str,
    brand_hi: &'static str,
    specular_rim: &'static str,
    apex_fill: &'static str,
}

const LIGHT_PALETTE: CrystalPalette = CrystalPalette {
    rim: "#15171c",
    brand: "#2c4fd1",
    brand_deep: "#1c3599",
    brand_hi: "#9cb8ff",
    specular_rim: "#ffffff",
    apex_fill: "#faf9f6",
};

const DARK_PALETTE: CrystalPalette = CrystalPalette {
    rim: "#f5f4f1",
    brand: "#7fa6ff",
    brand_deep: "#2c4fd1",
    brand_hi: "#d6e4ff",
    specular_rim: "#e6efff",
    apex_fill: "#0c0d10",
};

/// Stroke weights tuned for standard sizes vs tiny `<= 24px` ICO frames.
#[derive(Clone, Copy)]
struct CrystalWeights {
    rim_stroke: f32,
    specular_stroke: f32,
    strut_stroke: f32,
    crease_stroke: f32,
    core_stroke: f32,
    apex_radius: f32,
    apex_stroke: f32,
    tile_rim_width: f32,
}

const STANDARD_WEIGHTS: CrystalWeights = CrystalWeights {
    rim_stroke: 1.45,
    specular_stroke: 1.05,
    strut_stroke: 0.95,
    crease_stroke: 1.15,
    core_stroke: 0.65,
    apex_radius: 1.15,
    apex_stroke: 0.80,
    tile_rim_width: 10.0,
};

const SMALL_ICON_WEIGHTS: CrystalWeights = CrystalWeights {
    rim_stroke: 1.85,
    specular_stroke: 1.25,
    strut_stroke: 1.15,
    crease_stroke: 1.35,
    core_stroke: 0.85,
    apex_radius: 1.25,
    apex_stroke: 0.85,
    tile_rim_width: 22.0,
};

pub fn run() -> Result<()> {
    let root = workspace::root_dir()?;
    let branding_dir = root.join("assets/branding");
    fs::create_dir_all(&branding_dir)
        .with_context(|| format!("failed to create {}", branding_dir.display()))?;

    let dual_mark_svg = build_dual_theme_mark_svg();
    let app_icon_svg = build_app_icon_svg(STANDARD_WEIGHTS);

    fs::write(branding_dir.join("zaly-mark.svg"), &dual_mark_svg)?;
    fs::write(branding_dir.join("zaly-app-icon.svg"), &app_icon_svg)?;

    let app_icon_png = rasterize_svg_to_png(&app_icon_svg, APP_ICON_SIZE)?;
    fs::write(branding_dir.join("zaly.png"), &app_icon_png)?;

    let light_mark_svg = build_static_mark_svg(LIGHT_PALETTE, STANDARD_WEIGHTS);
    let dark_mark_svg = build_static_mark_svg(DARK_PALETTE, STANDARD_WEIGHTS);
    let light_mark_png = rasterize_svg_to_png(&light_mark_svg, UI_MARK_SIZE)?;
    let dark_mark_png = rasterize_svg_to_png(&dark_mark_svg, UI_MARK_SIZE)?;
    fs::write(branding_dir.join("zaly-mark-light.png"), &light_mark_png)?;
    fs::write(branding_dir.join("zaly-mark-dark.png"), &dark_mark_png)?;

    let small_app_icon_svg = build_app_icon_svg(SMALL_ICON_WEIGHTS);
    let mut ico_frames = Vec::with_capacity(ICO_SIZES.len());
    for &size in ICO_SIZES {
        let svg_src = if size <= 24 {
            &small_app_icon_svg
        } else {
            &app_icon_svg
        };
        let frame_png = rasterize_svg_to_png(svg_src, size)?;
        ico_frames.push((size, frame_png));
    }
    let ico_bytes = encode_png_ico(&ico_frames)?;
    fs::write(branding_dir.join("zaly.ico"), &ico_bytes)?;

    println!(
        "[gen-branding] wrote assets/branding/ (zaly-mark.svg: {} B, zaly-app-icon.svg: {} B, zaly.png: {} B, zaly.ico: {} B, zaly-mark-light.png: {} B, zaly-mark-dark.png: {} B)",
        dual_mark_svg.len(),
        app_icon_svg.len(),
        app_icon_png.len(),
        ico_bytes.len(),
        light_mark_png.len(),
        dark_mark_png.len(),
    );
    Ok(())
}

/// Canonical frameless `32x32` Zaly mark with `@media (prefers-color-scheme: dark)` CSS,
/// matching the 3D frosted glassmorphism cobalt-crystal aesthetic.
pub(crate) fn build_dual_theme_mark_svg() -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" fill="none">
  <title>Zaly</title>
  <style>
    .rim {{ stroke: {l_rim}; }}
    .brand-stroke {{ stroke: {l_brand}; }}
    .stop-brand {{ stop-color: {l_brand}; }}
    .stop-brand-deep {{ stop-color: {l_deep}; }}
    .stop-brand-hi {{ stop-color: {l_hi}; }}
    .stop-glass {{ stop-color: #ffffff; }}
    .facet-glint {{ fill: #ffffff; }}
    .facet-depth {{ fill: {l_deep}; }}
    .specular-rim {{ stroke: {l_spec}; }}
    .apex-dot {{ fill: {l_apex}; stroke: {l_brand}; }}
    @media (prefers-color-scheme: dark) {{
      .rim {{ stroke: {d_rim}; }}
      .brand-stroke {{ stroke: {d_brand}; }}
      .stop-brand {{ stop-color: {d_brand}; }}
      .stop-brand-deep {{ stop-color: {d_deep}; }}
      .stop-brand-hi {{ stop-color: {d_hi}; }}
      .stop-glass {{ stop-color: #ffffff; }}
      .facet-glint {{ fill: #ffffff; }}
      .facet-depth {{ fill: {d_deep}; }}
      .specular-rim {{ stroke: {d_spec}; }}
      .apex-dot {{ fill: {d_apex}; stroke: {d_brand}; }}
    }}
  </style>
  <defs>
    <clipPath id="zl-clip">
      <path d="M16 1.8L28.3 8.9V23.1L16 30.2L3.7 23.1V8.9Z" />
    </clipPath>
    <linearGradient id="zl-top" x1="14%" y1="0%" x2="86%" y2="100%">
      <stop offset="0%" class="stop-glass" stop-opacity="0.82" />
      <stop offset="48%" class="stop-brand-hi" stop-opacity="0.48" />
      <stop offset="100%" class="stop-brand" stop-opacity="0.18" />
    </linearGradient>
    <linearGradient id="zl-left" x1="0%" y1="10%" x2="100%" y2="95%">
      <stop offset="0%" class="stop-glass" stop-opacity="0.54" />
      <stop offset="55%" class="stop-brand" stop-opacity="0.22" />
      <stop offset="100%" class="stop-brand-deep" stop-opacity="0.16" />
    </linearGradient>
    <linearGradient id="zl-right" x1="10%" y1="0%" x2="90%" y2="100%">
      <stop offset="0%" class="stop-brand" stop-opacity="0.24" />
      <stop offset="100%" class="stop-brand-deep" stop-opacity="0.54" />
    </linearGradient>
    <linearGradient id="zl-core" x1="18%" y1="0%" x2="82%" y2="100%">
      <stop offset="0%" class="stop-brand-hi" stop-opacity="0.98" />
      <stop offset="46%" class="stop-brand" stop-opacity="0.96" />
      <stop offset="100%" class="stop-brand-deep" stop-opacity="0.90" />
    </linearGradient>
    <linearGradient id="zl-sheen" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" class="stop-glass" stop-opacity="0" />
      <stop offset="45%" class="stop-glass" stop-opacity="0.50" />
      <stop offset="62%" class="stop-glass" stop-opacity="0.14" />
      <stop offset="100%" class="stop-glass" stop-opacity="0" />
    </linearGradient>
  </defs>
  <polygon points="16,1.8 28.3,8.9 16,16 3.7,8.9" fill="url(#zl-top)" />
  <polygon points="3.7,8.9 16,16 16,30.2 3.7,23.1" fill="url(#zl-left)" />
  <polygon points="28.3,8.9 28.3,23.1 16,30.2 16,16" fill="url(#zl-right)" />
  <g class="rim" stroke-opacity="0.22" stroke-width="0.95" stroke-linecap="round">
    <line x1="16" y1="1.8" x2="16" y2="9.4" />
    <line x1="16" y1="22.6" x2="16" y2="30.2" />
    <line x1="3.7" y1="23.1" x2="9.8" y2="19.6" />
    <line x1="28.3" y1="23.1" x2="22.2" y2="19.6" />
  </g>
  <path d="M3.7 8.9L16 16L28.3 8.9" class="brand-stroke" stroke-opacity="0.42" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round" />
  <line x1="16" y1="16" x2="16" y2="30.2" class="rim" stroke-opacity="0.28" stroke-width="1.05" stroke-linecap="round" />
  <polygon points="9.2,10.0 22.8,10.0 22.8,13.0 14.6,20.2 21.1,20.2 22.8,23.2 9.2,23.2 9.2,20.2 17.4,13.0 10.9,13.0" class="facet-depth" fill-opacity="0.20" />
  <polygon points="9.2,9.4 22.8,9.4 22.8,12.4 14.6,19.6 21.1,19.6 22.8,22.6 9.2,22.6 9.2,19.6 17.4,12.4 10.9,12.4" fill="url(#zl-core)" />
  <polygon points="9.2,9.4 22.8,9.4 17.4,12.4 10.9,12.4" class="facet-glint" fill-opacity="0.42" />
  <polygon points="17.4,12.4 22.8,9.4 22.8,12.4 16,16 9.2,19.6" class="facet-glint" fill-opacity="0.20" />
  <polygon points="14.6,19.6 21.1,19.6 22.8,22.6 9.2,22.6 9.2,19.6" class="facet-depth" fill-opacity="0.24" />
  <path d="M9.2 9.4H22.8V12.4L14.6 19.6H21.1L22.8 22.6H9.2V19.6L17.4 12.4H10.9Z" class="brand-stroke" stroke-opacity="0.82" stroke-width="0.65" stroke-linejoin="round" />
  <path d="M9.5 9.6H22.5" class="specular-rim" stroke-opacity="0.62" stroke-width="0.55" stroke-linecap="round" />
  <g clip-path="url(#zl-clip)">
    <polygon points="3,6.8 14.2,0.2 28.6,22.2 17.4,28.8" fill="url(#zl-sheen)" />
  </g>
  <path d="M16 1.8L28.3 8.9V23.1L16 30.2L3.7 23.1V8.9Z" class="rim" stroke-opacity="0.84" stroke-width="1.45" stroke-linejoin="round" />
  <path d="M5.1 9.5L16 3.2" class="specular-rim" stroke-opacity="0.92" stroke-width="1.05" stroke-linecap="round" />
  <circle cx="16" cy="16" r="1.15" class="apex-dot" stroke-width="0.8" />
</svg>
"##,
        l_rim = LIGHT_PALETTE.rim,
        l_brand = LIGHT_PALETTE.brand,
        l_deep = LIGHT_PALETTE.brand_deep,
        l_hi = LIGHT_PALETTE.brand_hi,
        l_spec = LIGHT_PALETTE.specular_rim,
        l_apex = LIGHT_PALETTE.apex_fill,
        d_rim = DARK_PALETTE.rim,
        d_brand = DARK_PALETTE.brand,
        d_deep = DARK_PALETTE.brand_deep,
        d_hi = DARK_PALETTE.brand_hi,
        d_spec = DARK_PALETTE.specular_rim,
        d_apex = DARK_PALETTE.apex_fill,
    )
}

/// Static inline-attribute `32x32` frameless mark for deterministic `usvg`/`resvg` rasterization.
fn build_static_mark_svg(pal: CrystalPalette, w: CrystalWeights) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32" fill="none">
  <defs>
    {defs}
  </defs>
  {body}
</svg>
"##,
        defs = crystal_defs("zl", pal),
        body = crystal_body("zl", pal, w),
    )
}

/// Elevated 3D frosted alabaster glassmorphism squircle (`1024x1024`).
fn build_app_icon_svg(w: CrystalWeights) -> String {
    let pal = LIGHT_PALETTE;
    // Scale 32x32 crystal cleanly to 883.2x883.2 centered in 1024x1024 (height ~784px = 76.6%).
    let scale = 27.6_f32;
    let offset = (APP_ICON_SIZE as f32 - 32.0 * scale) / 2.0;
    let rim_el = if w.tile_rim_width > 0.0 {
        format!(
            r##"  <path d="{outer}" stroke="#15171c" stroke-opacity="0.12" stroke-width="4" />
  <path d="{rim}" stroke="url(#tile-rim)" stroke-width="{rw}" />"##,
            outer = SQUIRCLE_OUTER_PATH,
            rim = SQUIRCLE_RIM_PATH,
            rw = w.tile_rim_width,
        )
    } else {
        String::new()
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024" fill="none">
  <title>Zaly</title>
  <defs>
    <clipPath id="tile-clip">
      <path d="{outer}" />
    </clipPath>
    <linearGradient id="tile-bg" x1="12%" y1="0%" x2="88%" y2="100%">
      <stop offset="0%" stop-color="#ffffff" />
      <stop offset="48%" stop-color="#faf9f6" />
      <stop offset="100%" stop-color="#e8efff" />
    </linearGradient>
    <radialGradient id="tile-frost-hi" cx="22%" cy="16%" r="65%">
      <stop offset="0%" stop-color="#ffffff" stop-opacity="0.95" />
      <stop offset="60%" stop-color="#ffffff" stop-opacity="0.35" />
      <stop offset="100%" stop-color="#ffffff" stop-opacity="0" />
    </radialGradient>
    <radialGradient id="tile-glow" cx="50%" cy="48%" r="52%">
      <stop offset="0%" stop-color="#2c4fd1" stop-opacity="0.12" />
      <stop offset="52%" stop-color="#9cb8ff" stop-opacity="0.08" />
      <stop offset="100%" stop-color="#ffffff" stop-opacity="0" />
    </radialGradient>
    <radialGradient id="crystal-floor-shadow" cx="50%" cy="50%" r="50%">
      <stop offset="0%" stop-color="#1c3599" stop-opacity="0.18" />
      <stop offset="55%" stop-color="#15171c" stop-opacity="0.08" />
      <stop offset="100%" stop-color="#15171c" stop-opacity="0" />
    </radialGradient>
    <linearGradient id="tile-rim" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="#ffffff" stop-opacity="0.96" />
      <stop offset="35%" stop-color="#d6e4ff" stop-opacity="0.55" />
      <stop offset="72%" stop-color="#2c4fd1" stop-opacity="0.18" />
      <stop offset="100%" stop-color="#15171c" stop-opacity="0.22" />
    </linearGradient>
    {defs}
  </defs>
  <g clip-path="url(#tile-clip)">
    <rect x="0" y="0" width="1024" height="1024" fill="url(#tile-bg)" />
    <rect x="0" y="0" width="1024" height="1024" fill="url(#tile-frost-hi)" />
    <rect x="0" y="0" width="1024" height="1024" fill="url(#tile-glow)" />
    <ellipse cx="512" cy="872" rx="280" ry="44" fill="url(#crystal-floor-shadow)" />
  </g>
{rim_el}
  <g transform="translate({offset} {shadow_offset}) scale({scale})">
    <path d="M16 1.8L28.3 8.9V23.1L16 30.2L3.7 23.1V8.9Z" fill="#1c3599" fill-opacity="0.08" />
  </g>
  <g transform="translate({offset} {offset}) scale({scale})">
    {body}
  </g>
</svg>
"##,
        outer = SQUIRCLE_OUTER_PATH,
        rim_el = rim_el,
        defs = crystal_defs("ic", pal),
        body = crystal_body("ic", pal, w),
        offset = offset,
        shadow_offset = offset + 18.0,
        scale = scale,
    )
}

fn crystal_defs(prefix: &str, pal: CrystalPalette) -> String {
    format!(
        r##"<clipPath id="{p}-clip">
      <path d="M16 1.8L28.3 8.9V23.1L16 30.2L3.7 23.1V8.9Z" />
    </clipPath>
    <linearGradient id="{p}-top" x1="14%" y1="0%" x2="86%" y2="100%">
      <stop offset="0%" stop-color="#ffffff" stop-opacity="0.82" />
      <stop offset="48%" stop-color="{hi}" stop-opacity="0.48" />
      <stop offset="100%" stop-color="{brand}" stop-opacity="0.18" />
    </linearGradient>
    <linearGradient id="{p}-left" x1="0%" y1="10%" x2="100%" y2="95%">
      <stop offset="0%" stop-color="#ffffff" stop-opacity="0.54" />
      <stop offset="55%" stop-color="{brand}" stop-opacity="0.22" />
      <stop offset="100%" stop-color="{deep}" stop-opacity="0.16" />
    </linearGradient>
    <linearGradient id="{p}-right" x1="10%" y1="0%" x2="90%" y2="100%">
      <stop offset="0%" stop-color="{brand}" stop-opacity="0.24" />
      <stop offset="100%" stop-color="{deep}" stop-opacity="0.54" />
    </linearGradient>
    <linearGradient id="{p}-core" x1="18%" y1="0%" x2="82%" y2="100%">
      <stop offset="0%" stop-color="{hi}" stop-opacity="0.98" />
      <stop offset="46%" stop-color="{brand}" stop-opacity="0.96" />
      <stop offset="100%" stop-color="{deep}" stop-opacity="0.90" />
    </linearGradient>
    <linearGradient id="{p}-sheen" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="#ffffff" stop-opacity="0" />
      <stop offset="45%" stop-color="#ffffff" stop-opacity="0.50" />
      <stop offset="62%" stop-color="#ffffff" stop-opacity="0.14" />
      <stop offset="100%" stop-color="#ffffff" stop-opacity="0" />
    </linearGradient>"##,
        p = prefix,
        hi = pal.brand_hi,
        brand = pal.brand,
        deep = pal.brand_deep,
    )
}

fn crystal_body(prefix: &str, pal: CrystalPalette, w: CrystalWeights) -> String {
    format!(
        r##"<polygon points="16,1.8 28.3,8.9 16,16 3.7,8.9" fill="url(#{p}-top)" />
    <polygon points="3.7,8.9 16,16 16,30.2 3.7,23.1" fill="url(#{p}-left)" />
    <polygon points="28.3,8.9 28.3,23.1 16,30.2 16,16" fill="url(#{p}-right)" />
    <g stroke="{rim}" stroke-opacity="0.22" stroke-width="{strut_w}" stroke-linecap="round">
      <line x1="16" y1="1.8" x2="16" y2="9.4" />
      <line x1="16" y1="22.6" x2="16" y2="30.2" />
      <line x1="3.7" y1="23.1" x2="9.8" y2="19.6" />
      <line x1="28.3" y1="23.1" x2="22.2" y2="19.6" />
    </g>
    <path d="M3.7 8.9L16 16L28.3 8.9" stroke="{brand}" stroke-opacity="0.42" stroke-width="{crease_w}" stroke-linecap="round" stroke-linejoin="round" />
    <line x1="16" y1="16" x2="16" y2="30.2" stroke="{rim}" stroke-opacity="0.28" stroke-width="{crease_w}" stroke-linecap="round" />
    <polygon points="9.2,10.0 22.8,10.0 22.8,13.0 14.6,20.2 21.1,20.2 22.8,23.2 9.2,23.2 9.2,20.2 17.4,13.0 10.9,13.0" fill="{deep}" fill-opacity="0.20" />
    <polygon points="9.2,9.4 22.8,9.4 22.8,12.4 14.6,19.6 21.1,19.6 22.8,22.6 9.2,22.6 9.2,19.6 17.4,12.4 10.9,12.4" fill="url(#{p}-core)" />
    <polygon points="9.2,9.4 22.8,9.4 17.4,12.4 10.9,12.4" fill="#ffffff" fill-opacity="0.42" />
    <polygon points="17.4,12.4 22.8,9.4 22.8,12.4 16,16 9.2,19.6" fill="#ffffff" fill-opacity="0.20" />
    <polygon points="14.6,19.6 21.1,19.6 22.8,22.6 9.2,22.6 9.2,19.6" fill="{deep}" fill-opacity="0.24" />
    <path d="M9.2 9.4H22.8V12.4L14.6 19.6H21.1L22.8 22.6H9.2V19.6L17.4 12.4H10.9Z" stroke="{brand}" stroke-opacity="0.82" stroke-width="{core_w}" stroke-linejoin="round" />
    <path d="M9.5 9.6H22.5" stroke="{spec}" stroke-opacity="0.62" stroke-width="0.55" stroke-linecap="round" />
    <g clip-path="url(#{p}-clip)">
      <polygon points="3,6.8 14.2,0.2 28.6,22.2 17.4,28.8" fill="url(#{p}-sheen)" />
    </g>
    <path d="M16 1.8L28.3 8.9V23.1L16 30.2L3.7 23.1V8.9Z" stroke="{rim}" stroke-opacity="0.84" stroke-width="{rim_w}" stroke-linejoin="round" />
    <path d="M5.1 9.5L16 3.2" stroke="{spec}" stroke-opacity="0.92" stroke-width="{spec_w}" stroke-linecap="round" />
    <circle cx="16" cy="16" r="{apex_r}" fill="{apex_fill}" stroke="{brand}" stroke-width="{apex_w}" />"##,
        p = prefix,
        rim = pal.rim,
        brand = pal.brand,
        deep = pal.brand_deep,
        spec = pal.specular_rim,
        apex_fill = pal.apex_fill,
        strut_w = w.strut_stroke,
        crease_w = w.crease_stroke,
        core_w = w.core_stroke,
        rim_w = w.rim_stroke,
        spec_w = w.specular_stroke,
        apex_r = w.apex_radius,
        apex_w = w.apex_stroke,
    )
}

fn rasterize_svg_to_png(svg: &str, size: u32) -> Result<Vec<u8>> {
    let opt = usvg::Options::default();
    let resolvers = usvg::Resolvers::default();
    let tree =
        usvg::Tree::from_str(svg, &opt, &resolvers).context("failed to parse branding SVG")?;
    let src = tree.size();
    let scale_x = size as f32 / src.width();
    let scale_y = size as f32 / src.height();
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)
        .context("failed to allocate branding raster pixmap")?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale_x, scale_y);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let rgba = pixmap.take_demultiplied();
    let mut out = Cursor::new(Vec::new());
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Best, FilterType::Adaptive);
    encoder
        .write_image(&rgba, size, size, ColorType::Rgba8.into())
        .context("failed to encode branding PNG")?;
    Ok(out.into_inner())
}

/// Encode PNG-compressed 32bpp frames into a standard Windows `.ico` container.
fn encode_png_ico(frames: &[(u32, Vec<u8>)]) -> Result<Vec<u8>> {
    if frames.is_empty() || frames.len() > u16::MAX as usize {
        bail!("invalid ICO frame count: {}", frames.len());
    }
    let count = frames.len() as u16;
    let header_len = 6 + frames.len() * 16;
    let payload_len: usize = frames.iter().map(|(_, png)| png.len()).sum();
    let mut out = Vec::with_capacity(header_len + payload_len);

    // ICONDIR header: reserved=0, type=1 (ICO), count
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = header_len as u32;
    for &(size, ref png) in frames {
        if size == 0 || size > 256 {
            bail!("unsupported ICO frame dimension: {size}");
        }
        let dim = if size == 256 { 0u8 } else { size as u8 };
        let byte_len = u32::try_from(png.len()).context("ICO frame exceeds 4 GiB")?;
        out.push(dim); // bWidth
        out.push(dim); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&byte_len.to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&offset.to_le_bytes()); // dwImageOffset
        offset = offset
            .checked_add(byte_len)
            .context("ICO file size overflow")?;
    }

    for (_, png) in frames {
        out.extend_from_slice(png);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_svgs_parse_and_rasterize_cleanly() {
        let dual = build_dual_theme_mark_svg();
        assert!(dual.contains("prefers-color-scheme: dark"));
        assert!(dual.contains("#2c4fd1"));
        assert!(dual.contains("#7fa6ff"));
        assert!(
            usvg::Tree::from_str(
                &dual,
                &usvg::Options::default(),
                &usvg::Resolvers::default()
            )
            .is_ok()
        );

        let app_svg = build_app_icon_svg(STANDARD_WEIGHTS);
        let png = rasterize_svg_to_png(&app_svg, 64).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (64, 64));
        // Transparent corners outside the squircle, opaque alabaster-light interior at center.
        assert_eq!(decoded.get_pixel(0, 0).0[3], 0);
        assert_eq!(decoded.get_pixel(32, 32).0[3], 255);
        // Upper-left interior inside squircle should be bright alabaster white.
        let bg_px = decoded.get_pixel(12, 12).0;
        assert!(bg_px[0] >= 235 && bg_px[1] >= 235 && bg_px[2] >= 240);
    }

    #[test]
    fn png_ico_container_encodes_valid_header_and_frames() {
        let light_svg = build_static_mark_svg(LIGHT_PALETTE, STANDARD_WEIGHTS);
        let p16 = rasterize_svg_to_png(&light_svg, 16).unwrap();
        let p256 = rasterize_svg_to_png(&light_svg, 256).unwrap();
        let ico = encode_png_ico(&[(16, p16), (256, p256)]).unwrap();

        assert_eq!(&ico[0..4], &[0, 0, 1, 0]);
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]), 2);
        assert_eq!(ico[6], 16);
        assert_eq!(ico[22], 0); // 256 is encoded as 0 per ICO spec
    }
}
