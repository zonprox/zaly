//! Polished macOS `.dmg` packager (`cargo xtask package-macos-dmg`).
//!
//! Renders `dmg-background.png` deterministically via `usvg` + `resvg`, configures
//! `.VolumeIcon.icns` and Finder window geometry (`Zaly.app` left, `Applications` right),
//! and gracefully falls back to direct `hdiutil create -format UDZO` if headless Finder
//! AppleScript is unavailable on a CI runner.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ColorType, ImageEncoder};

const DMG_BG_WIDTH: u32 = 600;
const DMG_BG_HEIGHT: u32 = 400;

struct Options {
    app_path: PathBuf,
    out_path: PathBuf,
    volname: String,
}

struct StageCleanup(PathBuf);

impl Drop for StageCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct MountGuard {
    mount_point: Option<String>,
}

impl Drop for MountGuard {
    fn drop(&mut self) {
        if let Some(ref mp) = self.mount_point {
            let status = Command::new("hdiutil")
                .args(["detach", mp, "-quiet"])
                .status();
            if !status.is_ok_and(|s| s.success()) {
                let _ = Command::new("hdiutil")
                    .args(["detach", mp, "-force", "-quiet"])
                    .status();
            }
        }
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let opts = parse_args(args)?;
    package_dmg(&opts)
}

fn parse_args(args: &[String]) -> Result<Options> {
    let mut app_path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut volname = "Zaly".to_string();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--app" => {
                i += 1;
                app_path = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| anyhow!("--app requires a path"))?,
                ));
            }
            "--out" => {
                i += 1;
                out_path = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| anyhow!("--out requires a path"))?,
                ));
            }
            "--volname" => {
                i += 1;
                volname = args
                    .get(i)
                    .ok_or_else(|| anyhow!("--volname requires a value"))?
                    .clone();
            }
            other => bail!("unknown argument for package-macos-dmg: {other}"),
        }
        i += 1;
    }

    Ok(Options {
        app_path: app_path.ok_or_else(|| anyhow!("--app is required"))?,
        out_path: out_path.ok_or_else(|| anyhow!("--out is required"))?,
        volname,
    })
}

fn package_dmg(opts: &Options) -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("package-macos-dmg requires macOS (`hdiutil`)");
    }
    if !opts.app_path.is_dir() {
        bail!("Zaly.app bundle not found at {}", opts.app_path.display());
    }
    let out_parent = opts
        .out_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(out_parent)?;

    let stage_root = out_parent.join(format!(".dmg-stage-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage_root);
    fs::create_dir_all(&stage_root)?;
    let _cleanup = StageCleanup(stage_root.clone());

    let dmg_root = stage_root.join("dmg-root");
    fs::create_dir_all(&dmg_root)?;

    let app_name = opts
        .app_path
        .file_name()
        .ok_or_else(|| anyhow!("invalid --app path"))?;
    let staged_app = dmg_root.join(app_name);
    run_checked(
        Command::new("cp")
            .arg("-R")
            .arg(&opts.app_path)
            .arg(&staged_app),
        "cp -R Zaly.app",
    )?;

    #[cfg(unix)]
    std::os::unix::fs::symlink("/Applications", dmg_root.join("Applications"))
        .context("failed to symlink /Applications into DMG staging root")?;

    let bg_dir = dmg_root.join(".background");
    fs::create_dir_all(&bg_dir)?;
    let bg_png = render_dmg_background_png(DMG_BG_WIDTH, DMG_BG_HEIGHT)?;
    fs::write(bg_dir.join("background.png"), &bg_png)?;

    let icns_src = opts.app_path.join("Contents/Resources/Zaly.icns");
    let has_vol_icon = icns_src.is_file();
    if has_vol_icon {
        fs::copy(&icns_src, dmg_root.join(".VolumeIcon.icns"))?;
    }

    let size_mb = compute_dir_size_mb(&dmg_root)?.saturating_add(64);
    let rw_dmg = stage_root.join("temp-rw.dmg");
    let _ = fs::remove_file(&opts.out_path);

    if let Err(err) = create_styled_dmg(opts, &dmg_root, &rw_dmg, size_mb, has_vol_icon) {
        eprintln!(
            "[package-macos-dmg] styled RW DMG flow failed ({err}); falling back to direct UDZO hdiutil create"
        );
        let _ = fs::remove_file(&opts.out_path);
        run_checked(
            Command::new("hdiutil")
                .args(["create", "-volname", &opts.volname, "-srcfolder"])
                .arg(&dmg_root)
                .args([
                    "-size",
                    &format!("{size_mb}m"),
                    "-fs",
                    "HFS+",
                    "-ov",
                    "-format",
                    "UDZO",
                ])
                .arg(&opts.out_path),
            "hdiutil create UDZO fallback",
        )?;
    }

    println!("[package-macos-dmg] created {}", opts.out_path.display());
    Ok(())
}

fn create_styled_dmg(
    opts: &Options,
    dmg_root: &Path,
    rw_dmg: &Path,
    size_mb: u64,
    has_vol_icon: bool,
) -> Result<()> {
    run_checked(
        Command::new("hdiutil")
            .args(["create", "-volname", &opts.volname, "-srcfolder"])
            .arg(dmg_root)
            .args([
                "-size",
                &format!("{size_mb}m"),
                "-fs",
                "HFS+",
                "-ov",
                "-format",
                "UDRW",
            ])
            .arg(rw_dmg),
        "hdiutil create UDRW",
    )?;

    let attach_out = Command::new("hdiutil")
        .args(["attach", "-readwrite", "-noverify", "-noautoopen"])
        .arg(rw_dmg)
        .output()
        .context("failed to execute hdiutil attach")?;
    if !attach_out.status.success() {
        bail!(
            "hdiutil attach failed: {}",
            String::from_utf8_lossy(&attach_out.stderr)
        );
    }
    let stdout = String::from_utf8_lossy(&attach_out.stdout);
    let mount_point = parse_hdiutil_mount_point(&stdout)
        .ok_or_else(|| anyhow!("could not locate mount point in hdiutil output: {stdout}"))?;

    let mut guard = MountGuard {
        mount_point: Some(mount_point.clone()),
    };

    if has_vol_icon {
        let setfile_ok = Command::new("SetFile")
            .args(["-a", "C", &mount_point])
            .status()
            .is_ok_and(|s| s.success())
            || Command::new("xcrun")
                .args(["SetFile", "-a", "C", &mount_point])
                .status()
                .is_ok_and(|s| s.success());
        if !setfile_ok {
            eprintln!(
                "[package-macos-dmg] SetFile not available; skipping custom .VolumeIcon.icns flag"
            );
        }
    }

    if let Err(err) = apply_finder_layout(&opts.volname) {
        eprintln!("[package-macos-dmg] Finder AppleScript layout skipped (headless CI): {err}");
    }

    let _ = Command::new("sync").status();
    run_checked(
        Command::new("hdiutil").args(["detach", &mount_point, "-quiet"]),
        "hdiutil detach",
    )?;
    guard.mount_point = None;

    run_checked(
        Command::new("hdiutil")
            .args(["convert"])
            .arg(rw_dmg)
            .args(["-format", "UDZO", "-imagekey", "zlib-level=9", "-ov", "-o"])
            .arg(&opts.out_path),
        "hdiutil convert UDZO",
    )?;

    Ok(())
}

fn apply_finder_layout(volname: &str) -> Result<()> {
    let escaped_vol = volname.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!(
        r#"
tell application "Finder"
    tell disk "{escaped_vol}"
        open
        set current view of container window to icon view
        set toolbar visible of container window to false
        set statusbar visible of container window to false
        set the bounds of container window to {{200, 120, 800, 520}}
        set viewOptions to the icon view options of container window
        set arrangement of viewOptions to not arranged
        set icon size of viewOptions to 112
        set background picture of viewOptions to file ".background:background.png"
        set position of item "Zaly.app" of container window to {{160, 200}}
        set position of item "Applications" of container window to {{440, 200}}
        update without registering applications
        delay 1
        close
    end tell
end tell
"#
    );

    let out = Command::new("osascript")
        .args(["-e", &script])
        .output()
        .context("failed to launch osascript")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

fn parse_hdiutil_mount_point(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        if let Some(pos) = line.find("/Volumes/") {
            let mp = line[pos..].trim();
            if !mp.is_empty() {
                return Some(mp.to_string());
            }
        }
    }
    None
}

fn compute_dir_size_mb(dir: &Path) -> Result<u64> {
    fn walk(path: &Path) -> Result<u64> {
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() {
            return Ok(0);
        }
        if meta.is_file() {
            return Ok(meta.len());
        }
        let mut total = 0u64;
        if meta.is_dir() {
            for entry in fs::read_dir(path)? {
                let entry = entry?;
                total = total.saturating_add(walk(&entry.path())?);
            }
        }
        Ok(total)
    }
    let bytes = walk(dir)?;
    Ok((bytes / (1024 * 1024)).max(1))
}

fn run_checked(cmd: &mut Command, label: &str) -> Result<()> {
    let status = cmd
        .status()
        .with_context(|| format!("failed to launch `{label}`"))?;
    if !status.success() {
        bail!("`{label}` exited with status {status}");
    }
    Ok(())
}

/// Build the pure-vector `600x400` Finder DMG background SVG template with a light alabaster
/// surface and a centered cobalt drag arrow between `(160, 200)` and `(440, 200)`.
pub(crate) fn build_dmg_background_svg() -> String {
    r##"<svg xmlns="http://www.w3.org/2000/svg" width="600" height="400" viewBox="0 0 600 400" fill="none">
  <defs>
    <linearGradient id="dmg-bg" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="#ffffff" />
      <stop offset="55%" stop-color="#faf9f6" />
      <stop offset="100%" stop-color="#edf2ff" />
    </linearGradient>
    <radialGradient id="dmg-glow" cx="50%" cy="48%" r="48%">
      <stop offset="0%" stop-color="#2c4fd1" stop-opacity="0.09" />
      <stop offset="60%" stop-color="#9cb8ff" stop-opacity="0.04" />
      <stop offset="100%" stop-color="#ffffff" stop-opacity="0" />
    </radialGradient>
    <linearGradient id="dmg-arrow" x1="0%" y1="50%" x2="100%" y2="50%">
      <stop offset="0%" stop-color="#9cb8ff" stop-opacity="0.65" />
      <stop offset="55%" stop-color="#2c4fd1" stop-opacity="0.92" />
      <stop offset="100%" stop-color="#1c3599" stop-opacity="0.96" />
    </linearGradient>
  </defs>
  <rect x="0" y="0" width="600" height="400" fill="url(#dmg-bg)" />
  <rect x="0" y="0" width="600" height="400" fill="url(#dmg-glow)" />
  <rect x="88" y="120" width="144" height="144" rx="32" fill="#ffffff" fill-opacity="0.72" stroke="#2c4fd1" stroke-opacity="0.14" stroke-width="1.5" />
  <rect x="368" y="120" width="144" height="144" rx="32" fill="#ffffff" fill-opacity="0.72" stroke="#15171c" stroke-opacity="0.10" stroke-width="1.5" stroke-dasharray="6 5" />
  <line x1="256" y1="192" x2="334" y2="192" stroke="url(#dmg-arrow)" stroke-width="3.5" stroke-linecap="round" />
  <path d="M321 179L336 192L321 205" stroke="#2c4fd1" stroke-width="3.5" stroke-linecap="round" stroke-linejoin="round" />
  <circle cx="256" cy="192" r="3" fill="#9cb8ff" />
</svg>
"##
        .to_string()
}

pub(crate) fn render_dmg_background_png(width: u32, height: u32) -> Result<Vec<u8>> {
    let svg = build_dmg_background_svg();
    let opt = usvg::Options::default();
    let resolvers = usvg::Resolvers::default();
    let tree = usvg::Tree::from_str(&svg, &opt, &resolvers).context("failed to parse DMG SVG")?;
    let src = tree.size();
    let scale_x = width as f32 / src.width();
    let scale_y = height as f32 / src.height();
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .context("failed to allocate DMG background pixmap")?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale_x, scale_y);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let rgba = pixmap.take_demultiplied();
    let mut out = Cursor::new(Vec::new());
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Best, FilterType::Adaptive);
    encoder
        .write_image(&rgba, width, height, ColorType::Rgba8.into())
        .context("failed to encode DMG background PNG")?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dmg_background_svg_parses_and_rasterizes_cleanly() {
        let png = render_dmg_background_png(DMG_BG_WIDTH, DMG_BG_HEIGHT).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (DMG_BG_WIDTH, DMG_BG_HEIGHT));
        // Opaque alabaster surface at corner and cobalt drag arrow pixel near center.
        let corner = decoded.get_pixel(8, 8).0;
        assert_eq!(corner[3], 255);
        assert!(corner[0] >= 240 && corner[1] >= 240 && corner[2] >= 240);
        let arrow_tip = decoded.get_pixel(336, 192).0;
        assert!(
            arrow_tip[2] > arrow_tip[0],
            "expected cobalt blue arrow tip"
        );
    }

    #[test]
    fn parse_args_validates_required_and_optional_flags() {
        assert!(parse_args(&[]).is_err());
        assert!(parse_args(&["--app".into(), "dist/Zaly.app".into()]).is_err());
        let opts = parse_args(&[
            "--app".into(),
            "dist/Zaly.app".into(),
            "--out".into(),
            "dist/Zaly-macos-arm64.dmg".into(),
            "--volname".into(),
            "Zaly".into(),
        ])
        .unwrap();
        assert_eq!(opts.app_path, PathBuf::from("dist/Zaly.app"));
        assert_eq!(opts.out_path, PathBuf::from("dist/Zaly-macos-arm64.dmg"));
        assert_eq!(opts.volname, "Zaly");
    }

    #[test]
    fn parse_hdiutil_mount_point_extracts_volumes_path() {
        let sample = "/dev/disk4          \tGUID_partition_scheme          \t\n\
                      /dev/disk4s1        \tApple_HFS                      \t/Volumes/Zaly 1\n";
        assert_eq!(
            parse_hdiutil_mount_point(sample).as_deref(),
            Some("/Volumes/Zaly 1")
        );
        assert_eq!(parse_hdiutil_mount_point("/dev/disk4\tApple_HFS\n"), None);
    }
}
