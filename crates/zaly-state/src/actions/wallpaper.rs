//! Global and per-thread chat wallpaper validation, account-scoped storage copy, and GPU cache loading.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model::settings::{ShellSettingsPatch, WallpaperConfig};

use crate::AppRegistry;
use crate::actions::{lang_of, toast_async_if_guard};
use crate::media_cache::MediaCache;
use crate::runtime::{pick_files_native, spawn_bg};

pub const MAX_WALLPAPER_BYTES: u64 = 25 * 1024 * 1024;

fn fnv1a_128_hex(bytes: &[u8]) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0xaf63_bd4c_8601_b7df;
    for &b in bytes {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 = h2.wrapping_mul(0x0100_0000_01b3) ^ (b as u64);
    }
    format!("{h1:016x}{h2:016x}")
}

fn extension_for_image_format(fmt: image::ImageFormat) -> Option<&'static str> {
    match fmt {
        image::ImageFormat::Png => Some("png"),
        image::ImageFormat::Jpeg => Some("jpg"),
        image::ImageFormat::WebP => Some("webp"),
        image::ImageFormat::Gif => Some("gif"),
        image::ImageFormat::Bmp => Some("bmp"),
        _ => None,
    }
}

/// Validate a local wallpaper file (`<= 25 MiB`, `image::guess_format` allowed raster image)
/// and return its `(raw_bytes, extension)`.
fn read_and_validate_wallpaper(src: &Path) -> Result<(Vec<u8>, &'static str), String> {
    let meta = std::fs::metadata(src).map_err(|e| format!("Cannot read wallpaper file: {e}"))?;
    if !meta.is_file() {
        return Err("Wallpaper path is not a regular file".to_string());
    }
    if meta.len() == 0 {
        return Err("Wallpaper file is empty".to_string());
    }
    if meta.len() > MAX_WALLPAPER_BYTES {
        return Err("Wallpaper exceeds 25 MiB limit".to_string());
    }
    let file = std::fs::File::open(src).map_err(|e| format!("Failed opening wallpaper: {e}"))?;
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_WALLPAPER_BYTES) as usize);
    file.take(MAX_WALLPAPER_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed reading wallpaper: {e}"))?;
    if bytes.is_empty() {
        return Err("Wallpaper file is empty".to_string());
    }
    if (bytes.len() as u64) > MAX_WALLPAPER_BYTES {
        return Err("Wallpaper exceeds 25 MiB limit".to_string());
    }
    let fmt = image::guess_format(&bytes)
        .map_err(|_| "Unsupported or corrupt image format for wallpaper".to_string())?;
    let ext = extension_for_image_format(fmt)
        .ok_or_else(|| "Unsupported image format for wallpaper".to_string())?;
    Ok((bytes, ext))
}

/// Validate a local wallpaper file (`<= 25 MiB`, `image::guess_format` allowed raster image)
/// and write an atomic private copy into `dest_dir`.
pub fn validate_and_copy_wallpaper(src: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    let (bytes, ext) = read_and_validate_wallpaper(src)?;

    if !dest_dir.exists() {
        std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
        zaly_platform::process::set_dir_mode_0700(dest_dir);
    }
    zaly_platform::process::verify_private_dir(dest_dir)?;

    let hash = fnv1a_128_hex(&bytes);
    let dest_path = dest_dir.join(format!("wp-{hash}.{ext}"));
    if !dest_path.exists() {
        zaly_platform::process::write_atomic_private(&dest_path, &bytes)?;
    }
    Ok(dest_path)
}

/// Validate a local wallpaper file and store it encrypted at rest (`AES-256-GCM` via OS keyring)
/// inside `dest_dir` with `0600` private permissions.
pub fn validate_and_copy_wallpaper_encrypted(
    src: &Path,
    dest_dir: &Path,
    engine: &zalo_engine::ZaloEngine,
) -> Result<PathBuf, String> {
    let (bytes, _ext) = read_and_validate_wallpaper(src)?;
    let encrypted = engine.encrypt_account_blob("wallpaper", &bytes)?;

    if !dest_dir.exists() {
        std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
        zaly_platform::process::set_dir_mode_0700(dest_dir);
    }
    zaly_platform::process::verify_private_dir(dest_dir)?;

    let hash = fnv1a_128_hex(&bytes);
    let dest_path = dest_dir.join(format!("wp-{hash}.zenc"));
    if !dest_path.exists() {
        zaly_platform::process::write_atomic_private(&dest_path, &encrypted)?;
    }
    Ok(dest_path)
}

fn account_wallpapers_dir(reg: &AppRegistry, uid: &str) -> PathBuf {
    let safe_uid: String = uid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let seg = if safe_uid.is_empty() {
        "default".to_string()
    } else {
        safe_uid
    };
    reg.platform.data_dir().join("wallpapers").join(seg)
}

fn evict_old_wallpaper_from_cache(old_path: Option<&str>, cx: &mut App) {
    let Some(old) = old_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let still_used = {
        let wp = &AppRegistry::get(cx)
            .settings
            .read(cx)
            .shell_settings
            .wallpaper;
        wp.global_path.as_deref() == Some(old) || wp.per_thread.values().any(|v| v == old)
    };
    if !still_used {
        MediaCache::evict_src_on_app(cx, old);
        let _ = MediaCache::flush_dropped_images(cx);
    }
}

/// Open a native image picker and apply the selected wallpaper globally or for `thread_id`.
pub fn pick_and_set_wallpaper(thread_id: Option<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let guard = reg.session_guard(cx);
    let lang = reg.lang(cx);
    let title = t(
        lang,
        "Chọn ảnh nền cuộc trò chuyện",
        "Choose chat wallpaper",
    )
    .to_string();

    cx.spawn(async move |cx: &mut AsyncApp| {
        let picked = spawn_bg(async move { pick_files_native(&title, true, false).await })
            .await
            .unwrap_or_default();
        let Some(src) = picked.into_iter().next() else {
            return;
        };
        cx.update(|cx| {
            if guard.is_valid(reg.session.read(cx)) && !reg.session.read(cx).app_locked {
                set_custom_wallpaper_from_file(thread_id, src, cx);
            }
        });
    })
    .detach();
}

/// Validate, copy into account wallpaper storage off UI thread, apply to settings, and warm GPU cache.
pub fn set_custom_wallpaper_from_file(thread_id: Option<String>, src_path: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || src_path.trim().is_empty() {
        return;
    }
    let uid = reg.session.read(cx).effective_uid().to_string();
    let wp_dir = account_wallpapers_dir(&reg, &uid);
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let src_bg = PathBuf::from(src_path);
        let engine_bg = std::sync::Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                validate_and_copy_wallpaper_encrypted(&src_bg, &wp_dir, &engine_bg)
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;

        let lang = lang_of(&reg, cx);
        match res {
            Ok(Ok(dest_path)) => {
                let dest_str = dest_path.to_string_lossy().to_string();
                cx.update(|cx| {
                    let s = reg.session.read(cx);
                    if !guard.is_valid(s) || s.app_locked {
                        return;
                    }
                    let mut wp: WallpaperConfig =
                        reg.settings.read(cx).shell_settings.wallpaper.clone();
                    let old_path = if let Some(ref tid) = thread_id {
                        wp.per_thread.insert(tid.clone(), dest_str.clone())
                    } else {
                        wp.global_preset = None;
                        wp.global_path.replace(dest_str.clone())
                    };
                    let _ = reg.update_shell_settings(
                        &ShellSettingsPatch {
                            wallpaper: Some(wp),
                            ..Default::default()
                        },
                        cx,
                    );
                    evict_old_wallpaper_from_cache(old_path.as_deref(), cx);

                    if let Some(cache) = cx.try_global::<MediaCache>().cloned() {
                        let reg_cb = reg.clone();
                        let _ =
                            reg.request_local_cached_image(&cache, dest_str, 1920, 0, move |_| {
                                // Best-effort prewarm; GPUI views observe SettingsStore / MediaCache.
                                let _ = reg_cb;
                            });
                    }
                    reg.show_toast(
                        t(lang, "Đã cập nhật hình nền", "Wallpaper updated"),
                        false,
                        cx,
                    );
                });
            }
            Ok(Err(err)) => toast_async_if_guard(&reg, &guard, err, true, cx),
            Err(err) => toast_async_if_guard(&reg, &guard, err.to_string(), true, cx),
        }
    })
    .detach();
}

/// Clear either the per-thread override or the global custom/preset wallpaper.
pub fn clear_wallpaper(thread_id: Option<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let mut wp = reg.settings.read(cx).shell_settings.wallpaper.clone();
    let old_path = if let Some(ref tid) = thread_id {
        wp.per_thread.remove(tid)
    } else {
        wp.global_preset = None;
        wp.global_path.take()
    };
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            wallpaper: Some(wp),
            ..Default::default()
        },
        cx,
    );
    evict_old_wallpaper_from_cache(old_path.as_deref(), cx);
}

/// Set a built-in global wallpaper preset (or clear when `preset` is `None`).
pub fn set_wallpaper_preset(preset: Option<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let mut wp = reg.settings.read(cx).shell_settings.wallpaper.clone();
    let old_path = wp.global_path.take();
    wp.global_preset = preset
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            wallpaper: Some(wp),
            ..Default::default()
        },
        cx,
    );
    evict_old_wallpaper_from_cache(old_path.as_deref(), cx);
}

/// Update wallpaper opacity (`0.05..=1.0`) and blur toggle.
pub fn set_wallpaper_style(opacity: f32, blur: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let mut wp = reg.settings.read(cx).shell_settings.wallpaper.clone();
    wp.opacity = if opacity.is_finite() {
        opacity.clamp(0.05, 1.0)
    } else {
        wp.opacity
    };
    wp.blur = blur;
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            wallpaper: Some(wp),
            ..Default::default()
        },
        cx,
    );
}

/// Update wallpaper brightness (`0.40..=1.60`, default `1.0`).
pub fn set_wallpaper_brightness(brightness: f32, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || !brightness.is_finite() {
        return;
    }
    let mut wp = reg.settings.read(cx).shell_settings.wallpaper.clone();
    wp.brightness = brightness.clamp(0.40, 1.60);
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            wallpaper: Some(wp),
            ..Default::default()
        },
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_and_copy_wallpaper_rejects_invalid_and_oversized_and_accepts_png() {
        let dir =
            zaly_platform::process::create_private_temp_dir("zaly-wp-test").expect("private dir");
        let dest = dir.join("wallpapers");

        let bad_file = dir.join("fake.png");
        std::fs::write(&bad_file, b"<html>error</html>").expect("write html");
        assert!(validate_and_copy_wallpaper(&bad_file, &dest).is_err());

        let oversized_file = dir.join("huge.png");
        {
            let f = std::fs::File::create(&oversized_file).expect("create huge file");
            f.set_len(MAX_WALLPAPER_BYTES + 1)
                .expect("set huge file len");
        }
        let oversized_err = validate_and_copy_wallpaper(&oversized_file, &dest)
            .expect_err("oversized >25 MiB wallpaper must be rejected");
        assert!(oversized_err.contains("25 MiB"));

        // Minimal 1x1 valid PNG
        let png_bytes: Vec<u8> = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let good_file = dir.join("bg.png");
        std::fs::write(&good_file, &png_bytes).expect("write png");
        let copied = validate_and_copy_wallpaper(&good_file, &dest).expect("copy wallpaper");
        assert!(copied.is_file());
        assert!(copied.starts_with(&dest));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
