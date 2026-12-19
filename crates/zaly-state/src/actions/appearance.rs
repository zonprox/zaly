//! Appearance, OLED theme, Morphing Dock, `start_minimized`, and custom `.ttf` font actions.

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model::settings::{DockRevealMode, ShellSettingsPatch};

use crate::AppRegistry;
use crate::runtime::{pick_font_file_native, spawn_bg};
use crate::runtime_fonts;

/// Update the active theme (`"dark" | "oled" | "light" | "system"`).
pub fn set_theme_mode(theme: String, cx: &mut App) {
    let clean = theme.trim().to_ascii_lowercase();
    if !matches!(clean.as_str(), "dark" | "oled" | "light" | "system") {
        return;
    }
    let reg = AppRegistry::cloned(cx);
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            theme: Some(clean),
            ..Default::default()
        },
        cx,
    );
}

/// Toggle launching minimized to tray (`start_minimized`).
pub fn set_start_minimized(enabled: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            start_minimized: Some(enabled),
            ..Default::default()
        },
        cx,
    );
}

/// Collapse or expand the desktop sidebar into the Morphing Dock floating pill.
pub fn set_dock_collapsed(collapsed: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            sidebar_collapsed: Some(collapsed),
            ..Default::default()
        },
        cx,
    );
}

/// Persist the vertical resting ratio (`0.05..=0.95`) of the Morphing Dock pill.
pub fn set_dock_pill_y_ratio(ratio: f32, cx: &mut App) {
    if !ratio.is_finite() {
        return;
    }
    let clamped = ratio.clamp(0.05, 0.95);
    let reg = AppRegistry::cloned(cx);
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            dock_pill_y_ratio: Some(clamped),
            ..Default::default()
        },
        cx,
    );
}

/// Persist the Morphing Dock reveal mode (`Click` vs `HoverEdge`).
pub fn set_dock_reveal_mode(mode: DockRevealMode, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            dock_reveal_mode: Some(mode),
            ..Default::default()
        },
        cx,
    );
}

/// Pure predicate for whether the Morphing Dock hover-peek popover may open.
pub fn dock_peek_allowed(open: bool, sidebar_collapsed: bool, compact_layout: bool) -> bool {
    open && (sidebar_collapsed || compact_layout)
}

/// Toggle the transient hover quick-peek unread cards popover on the Morphing Dock.
pub fn set_dock_peek_open(open: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.overlay.update(cx, |o, cx| {
        let target = dock_peek_allowed(open, o.sidebar_collapsed, o.compact_layout);
        if o.dock_peek_open != target {
            o.dock_peek_open = target;
            cx.notify();
        }
    });
}

/// Enumerate installed system, user, and imported custom `.ttf`/`.otf` font families off the UI thread.
pub fn load_available_fonts(on_done: impl FnOnce(Vec<String>, &mut App) + 'static, cx: &mut App) {
    let custom_dir = AppRegistry::try_get(cx)
        .map(|reg| runtime_fonts::app_custom_fonts_dir(reg.platform.data_dir()));
    cx.spawn(async move |cx: &mut AsyncApp| {
        let families = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                runtime_fonts::enumerate_fonts_with_custom_dir(custom_dir.as_deref())
                    .into_iter()
                    .map(|f| f.family)
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        cx.update(|cx| on_done(families, cx));
    })
    .detach();
}

/// Open a native file picker for a `.ttf`/`.otf` font file, import it into Zaly's private
/// font directory, register it immediately in GPUI's `TextSystem`, and apply it as the UI font.
pub fn pick_and_import_custom_font(
    on_imported: impl FnOnce(String, &mut App) + 'static,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if reg.session.read(cx).app_locked {
        return;
    }
    let lang = reg.lang(cx);
    let title = t(
        lang,
        "Chọn tệp phông chữ (.ttf / .otf)",
        "Choose Font File (.ttf / .otf)",
    )
    .to_string();
    let dest_dir = runtime_fonts::app_custom_fonts_dir(reg.platform.data_dir());
    let seq = reg.settings.update(cx, |s, _| {
        s.font_apply_seq = s.font_apply_seq.wrapping_add(1);
        s.font_apply_seq
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let Some(src) = spawn_bg(async move { pick_font_file_native(&title).await })
            .await
            .ok()
            .flatten()
        else {
            return;
        };
        let src_path = std::path::PathBuf::from(src);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                runtime_fonts::validate_and_import_font_file(&src_path, &dest_dir)
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;

        cx.update(|cx| {
            if reg.settings.read(cx).font_apply_seq != seq {
                return;
            }
            let lang = reg.lang(cx);
            match res {
                Ok(Ok((family, _dest, faces))) => {
                    if let Err(err) = cx.text_system().add_fonts(faces) {
                        reg.show_toast(err.to_string(), true, cx);
                        return;
                    }
                    let _ = reg.update_shell_settings(
                        &ShellSettingsPatch {
                            ui_font_family: Some(family.clone()),
                            ..Default::default()
                        },
                        cx,
                    );
                    let msg = if lang.is_en() {
                        format!("Imported and applied font \"{family}\"")
                    } else {
                        format!("Đã nhập và áp dụng phông chữ \"{family}\"")
                    };
                    reg.show_toast(msg, false, cx);
                    on_imported(family, cx);
                }
                Ok(Err(err)) => reg.show_toast(err, true, cx),
                Err(err) => reg.show_toast(err.to_string(), true, cx),
            }
        });
    })
    .detach();
}

/// Load custom `.ttf`/`.otf` font bytes off the UI thread, register them in GPUI's `TextSystem`,
/// and persist `ShellSettings::ui_font_family` immediately (`None` resets to platform default).
pub fn apply_ui_font_family(family: Option<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let seq = reg.settings.update(cx, |s, _| {
        s.font_apply_seq = s.font_apply_seq.wrapping_add(1);
        s.font_apply_seq
    });
    let clean = family
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let Some(fam_name) = clean else {
        let _ = reg.update_shell_settings(
            &ShellSettingsPatch {
                ui_font_family: Some(String::new()),
                ..Default::default()
            },
            cx,
        );
        return;
    };

    if fam_name.eq_ignore_ascii_case("Inter") || fam_name == ".SystemUIFont" {
        let _ = reg.update_shell_settings(
            &ShellSettingsPatch {
                ui_font_family: Some(fam_name),
                ..Default::default()
            },
            cx,
        );
        return;
    }

    let fam_bg = fam_name.clone();
    let custom_dir = runtime_fonts::app_custom_fonts_dir(reg.platform.data_dir());
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                runtime_fonts::load_font_family_bytes_with_custom_dir(
                    Some(custom_dir.as_path()),
                    &fam_bg,
                )
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;

        match res {
            Ok(Ok(faces)) => {
                cx.update(|cx| {
                    if reg.settings.read(cx).font_apply_seq != seq {
                        return;
                    }
                    if let Err(err) = cx.text_system().add_fonts(faces) {
                        reg.show_toast(err.to_string(), true, cx);
                        return;
                    }
                    let _ = reg.update_shell_settings(
                        &ShellSettingsPatch {
                            ui_font_family: Some(fam_name),
                            ..Default::default()
                        },
                        cx,
                    );
                });
            }
            Ok(Err(err)) => {
                cx.update(|cx| {
                    if reg.settings.read(cx).font_apply_seq == seq {
                        reg.show_toast(err, true, cx);
                    }
                });
            }
            Err(err) => {
                cx.update(|cx| {
                    if reg.settings.read(cx).font_apply_seq == seq {
                        reg.show_toast(err.to_string(), true, cx);
                    }
                });
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::SettingsStore;

    #[test]
    fn dock_peek_allowed_works_in_collapsed_and_compact_modes() {
        assert!(!dock_peek_allowed(false, true, true));
        assert!(!dock_peek_allowed(true, false, false));
        assert!(dock_peek_allowed(true, true, false));
        assert!(dock_peek_allowed(true, false, true));
        assert!(dock_peek_allowed(true, true, true));
    }

    #[test]
    fn font_apply_seq_invalidates_stale_async_font_applications() {
        let mut s = SettingsStore::default();
        s.font_apply_seq = s.font_apply_seq.wrapping_add(1);
        let first_seq = s.font_apply_seq;
        // Rapid reset to default/Inter increments `font_apply_seq`.
        s.font_apply_seq = s.font_apply_seq.wrapping_add(1);
        assert_ne!(s.font_apply_seq, first_seq);
    }
}
