//! GPUI application bootstrap: `ZaloEngine` & `PlatformServices` wiring, `AppRegistry`,
//! `RootShell`, call window synchronization, display refresh detection, and tray lifecycle.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, AppContext, AsyncApp, Bounds, Context, Entity, Pixels, Point, QuitMode, Subscription,
    Window, WindowBounds, WindowHandle, WindowOptions, WindowVisibility, px, size,
};
use gpui_component::Root;
use zalo_domain::config::ZaloCoreConfig;
use zalo_domain::events::DomainEvent;
use zalo_domain::model::settings::{StartupWindowPlan, WindowGeometry};
use zalo_domain::ports::platform::{MemoryTrimPort, PlatformShell as _};
use zalo_engine::ZaloEngine;
use zaly_platform::{PlatformDiskSpace, PlatformMemoryTrim, PlatformServices, paths, updater};
use zaly_state::{
    AppEvent, AppRegistry, DisplayInfo, SettingsStore, actions, event_pump, init_app_registry,
    media_cache::MediaCache, runtime,
};
use zaly_ui::design::icons::ZalyAssets;
use zaly_ui::design::primitives::title_bar::{
    recommended_window_background, unified_titlebar_options, unified_window_decorations,
};
use zaly_ui::design::theme::{
    sync_gpui_component_theme, sync_gpui_component_theme_from_settings, window_appearance_is_dark,
};
use zaly_ui::{
    IncomingWindowManager, RootShell, close_settings_window, open_or_focus_settings_window,
    reset_ui_globals, sync_active_call_window, sync_media_viewer_window,
};

use crate::cli::CliOptions;
use crate::{menus, selftest};

const DEFAULT_DISPLAY_HZ: u32 = 120;
const BOUNDS_SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
const TRAY_STARTUP_WAIT_STEP: Duration = Duration::from_millis(25);
const TRAY_STARTUP_WAIT_MAX_STEPS: usize = 24;
const TRAY_TOGGLE_FOCUS_GRACE: Duration = Duration::from_millis(400);

type MainWindowPlan = (Option<(f64, f64)>, f64, f64, bool, f64, f64);

fn should_start_minimized(shell_start_minimized: bool, opts: &CliOptions) -> bool {
    (shell_start_minimized || opts.minimized) && !opts.is_headless_self_test()
}

fn clamp_chat_window_geometry(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
    maximized: bool,
) -> Option<(f64, f64, f64, f64, f64, bool)> {
    if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
        return None;
    }
    let safe_scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let mut phys_w = (width * safe_scale).round().max(0.0) as u32;
    let mut phys_h = (height * safe_scale).round().max(0.0) as u32;
    if width >= 420.0 && (phys_w as f64 / safe_scale) < 420.0 {
        phys_w = (width * safe_scale).ceil().max(0.0) as u32;
    }
    if height >= 420.0 && (phys_h as f64 / safe_scale) < 420.0 {
        phys_h = (height * safe_scale).ceil().max(0.0) as u32;
    }
    let geom = WindowGeometry {
        width: phys_w,
        height: phys_h,
        x: (x * safe_scale).round() as i32,
        y: (y * safe_scale).round() as i32,
        maximized,
        scale: safe_scale,
    };
    if geom.is_valid() && geom.is_chat_layout() {
        Some((x, y, width, height, safe_scale, maximized))
    } else {
        None
    }
}

fn extract_chat_window_bounds(window: &Window) -> Option<(f64, f64, f64, f64, f64, bool)> {
    let maximized = window.is_maximized();
    let (origin, size_px) = if maximized {
        match window.window_bounds() {
            WindowBounds::Windowed(b)
            | WindowBounds::Maximized(b)
            | WindowBounds::Fullscreen(b) => (b.origin, b.size),
        }
    } else {
        (window.bounds().origin, window.viewport_size())
    };
    clamp_chat_window_geometry(
        f32::from(origin.x) as f64,
        f32::from(origin.y) as f64,
        f32::from(size_px.width) as f64,
        f32::from(size_px.height) as f64,
        window.scale_factor() as f64,
        maximized,
    )
}

pub(crate) fn persist_main_window_bounds(reg: &AppRegistry, window: &Window, cx: &App) {
    if !reg.logged_in(cx) {
        return;
    }
    if let Some((x, y, width, height, scale, maximized)) = extract_chat_window_bounds(window) {
        reg.save_window_bounds(x, y, width, height, scale, maximized);
    }
}

fn select_main_window_plan(
    logged_in: bool,
    is_initial_boot: bool,
    boot_win: &StartupWindowPlan,
    saved_chat: (Option<(f64, f64)>, f64, f64, bool),
) -> MainWindowPlan {
    if logged_in || (is_initial_boot && boot_win.has_saved_session) {
        (
            saved_chat.0,
            saved_chat.1,
            saved_chat.2,
            saved_chat.3,
            420.0,
            420.0,
        )
    } else if !boot_win.has_saved_session {
        (
            None,
            boot_win.inner_w,
            boot_win.inner_h,
            boot_win.maximized,
            boot_win.min_w,
            boot_win.min_h,
        )
    } else {
        (None, 400.0, 640.0, false, 340.0, 500.0)
    }
}

fn should_use_saved_chat_position(
    saved_pos: Option<(f64, f64)>,
    width: f64,
    height: f64,
    monitors: &[(i32, i32, i32, i32)],
) -> Option<(f64, f64)> {
    let (x, y) = saved_pos?;
    if x.is_finite()
        && y.is_finite()
        && zaly_platform::settings::bounds_is_sane(
            x.round() as i32,
            y.round() as i32,
            width,
            height,
            monitors,
        )
    {
        Some((x, y))
    } else {
        None
    }
}

fn resolve_window_bounds(
    saved_pos: Option<(f64, f64)>,
    width: f64,
    height: f64,
    cx: &App,
) -> Bounds<Pixels> {
    let win_size = size(px(width as f32), px(height as f32));
    let monitors: Vec<(i32, i32, i32, i32)> = cx
        .displays()
        .into_iter()
        .map(|d| {
            let b = d.bounds();
            (
                f32::from(b.origin.x).round() as i32,
                f32::from(b.origin.y).round() as i32,
                f32::from(b.size.width).round().max(0.0) as i32,
                f32::from(b.size.height).round().max(0.0) as i32,
            )
        })
        .collect();
    if let Some((x, y)) = should_use_saved_chat_position(saved_pos, width, height, &monitors) {
        Bounds::new(
            Point {
                x: px(x as f32),
                y: px(y as f32),
            },
            win_size,
        )
    } else {
        Bounds::centered(None, win_size, cx)
    }
}

struct MainWindowTracker {
    _bounds_sub: Subscription,
    _vis_sub: Subscription,
    _act_sub: Subscription,
    bounds_save_seq: u64,
    pending_bounds: Option<(f64, f64, f64, f64, f64, bool)>,
    last_deactivated_at: Option<std::time::Instant>,
}

impl MainWindowTracker {
    fn new(
        reg: AppRegistry,
        platform: Arc<PlatformServices>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let reg_bounds = reg.clone();
        let platform_bounds = Arc::clone(&platform);
        let bounds_sub = cx.observe_window_bounds(window, move |this, window, cx| {
            if !reg_bounds.logged_in(cx) {
                return;
            }
            let Some(bounds) = extract_chat_window_bounds(window) else {
                return;
            };
            this.pending_bounds = Some(bounds);
            this.bounds_save_seq = this.bounds_save_seq.wrapping_add(1);
            let seq = this.bounds_save_seq;
            let platform_save = Arc::clone(&platform_bounds);
            cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(BOUNDS_SAVE_DEBOUNCE).await;
                let to_save = weak
                    .update(cx, |this, _| {
                        if this.bounds_save_seq == seq {
                            this.pending_bounds.take()
                        } else {
                            None
                        }
                    })
                    .ok()
                    .flatten();
                if let Some((x, y, width, height, scale, maximized)) = to_save {
                    let _ = runtime::spawn_bg(async move {
                        let _ = tokio::task::spawn_blocking(move || {
                            platform_save.save_window_bounds(x, y, width, height, scale, maximized);
                        })
                        .await;
                    })
                    .await;
                }
            })
            .detach();
        });

        let reg_vis = reg.clone();
        let vis_sub = cx.observe_window_visibility(window, move |this, visibility, window, cx| {
            if visibility == WindowVisibility::Hidden {
                this.pending_bounds = None;
                this.bounds_save_seq = this.bounds_save_seq.wrapping_add(1);
                persist_main_window_bounds(&reg_vis, window, cx);
            }
        });

        let act_sub = cx.observe_window_activation(window, move |this, window, _cx| {
            let active = window.is_window_active();
            reg.set_window_focused(active);
            this.last_deactivated_at = if active {
                None
            } else {
                Some(std::time::Instant::now())
            };
        });

        Self {
            _bounds_sub: bounds_sub,
            _vis_sub: vis_sub,
            _act_sub: act_sub,
            bounds_save_seq: 0,
            pending_bounds: None,
            last_deactivated_at: None,
        }
    }
}

/// Compute clamped display refresh rate (30–500 Hz) from a frame interval in seconds.
pub fn hz_from_refresh_secs(secs: f64) -> Option<u32> {
    if secs > 0.0 && secs.is_finite() {
        Some((1.0 / secs).round().clamp(30.0, 500.0) as u32)
    } else {
        None
    }
}

/// Detect the primary display refresh rate from GPUI (defaulting to 120 Hz).
pub fn detect_display_hz(cx: &App) -> u32 {
    cx.primary_display()
        .and_then(|d| d.refresh_interval())
        .and_then(|dur| hz_from_refresh_secs(dur.as_secs_f64()))
        .unwrap_or(DEFAULT_DISPLAY_HZ)
}

fn init_tracing(opts: &CliOptions) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,zbus=warn,ksni=warn"));
    #[cfg(target_os = "windows")]
    if selftest::should_redirect_windows_log(&opts.app_config, opts)
        && let Some(mut file) = zalo_domain::paths::default_data_dir().ok().and_then(|dir| {
            let _ = std::fs::create_dir_all(&dir);
            if std::fs::symlink_metadata(&dir)
                .is_ok_and(|md| md.file_type().is_symlink() || !md.is_dir())
            {
                return None;
            }
            let log_path = zalo_domain::paths::app_log_path(&dir);
            if std::fs::symlink_metadata(&log_path).is_ok_and(|md| md.file_type().is_symlink()) {
                return None;
            }
            zaly_platform::process::rotate_log_if_oversized(
                &log_path,
                zaly_platform::process::MAX_LOG_BYTES,
            );
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .ok()
        })
    {
        use std::io::Write as _;
        let _ = writeln!(
            file,
            "\n--- zaly v{} start pid={} ({}/{}) ---",
            env!("CARGO_PKG_VERSION"),
            std::process::id(),
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(false)
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file))
            .try_init();
        return;
    }
    let use_ansi = opts.app_config.stderr_log || opts.is_headless_self_test();
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_ansi(use_ansi)
        .try_init();
}

fn load_ui_fonts(cx: &App) {
    #[cfg(not(target_os = "macos"))]
    {
        let faces = zaly_assets::fonts::INTER_FACES
            .iter()
            .map(|bytes| std::borrow::Cow::Borrowed(*bytes))
            .collect();
        if let Err(err) = cx.text_system().add_fonts(faces) {
            tracing::warn!("[ui-font] failed to load embedded Inter font faces: {err:?}");
        } else {
            tracing::info!("[ui-font] loaded embedded Inter v4.1 font faces");
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
    }
}

fn load_emoji_font(platform: &PlatformServices, cx: &App) {
    if let Some(font_bytes) = platform.ensure_emoji_font_bytes() {
        if let Err(err) = cx
            .text_system()
            .add_fonts(vec![std::borrow::Cow::Owned(font_bytes)])
        {
            tracing::warn!("[emoji-font] failed to load Zalo Emoji (sbix) font: {err:?}");
        } else {
            tracing::info!("[emoji-font] loaded Zalo Emoji (sbix) font successfully");
        }
    }
}

#[derive(Clone)]
struct MainWindowCtl {
    reg: AppRegistry,
    platform: Arc<PlatformServices>,
    boot_win: StartupWindowPlan,
    icon: Option<Arc<image::RgbaImage>>,
    main_win: Rc<RefCell<Option<WindowHandle<Root>>>>,
    tracker: Rc<RefCell<Option<Entity<MainWindowTracker>>>>,
    reopening: Rc<RefCell<bool>>,
    opts: CliOptions,
}

impl MainWindowCtl {
    fn open(&self, is_initial_boot: bool, cx: &mut App) {
        if *self.reopening.borrow() && self.main_win.borrow().is_none() {
            return;
        }
        let logged_in = self.reg.session.read(cx).logged_in;
        let saved_chat = if logged_in || (is_initial_boot && self.boot_win.has_saved_session) {
            self.reg.saved_chat_window_bounds()
        } else {
            (
                None,
                self.boot_win.inner_w,
                self.boot_win.inner_h,
                self.boot_win.maximized,
            )
        };
        let (saved_pos, w, h, maximized, min_w, min_h) =
            select_main_window_plan(logged_in, is_initial_boot, &self.boot_win, saved_chat);
        let bounds = resolve_window_bounds(saved_pos, w, h, cx);
        let window_bounds = if selftest::should_maximize_main_window(maximized, &self.opts) {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        };
        let initial_title = "Zaly".to_string();
        let show_and_focus = selftest::should_show_main_window(&self.opts);
        let translucent = {
            let s = &self.reg.settings.read(cx).shell_settings;
            s.window_translucency && !s.high_contrast && s.theme != "oled"
        };
        let window_opts = WindowOptions {
            window_bounds: Some(window_bounds),
            titlebar: Some(unified_titlebar_options(initial_title.into())),
            focus: show_and_focus,
            show: show_and_focus,
            is_resizable: true,
            is_minimizable: true,
            app_owns_titlebar_drag: true,
            app_id: Some("zaly".to_string()),
            window_min_size: Some(size(px(min_w as f32), px(min_h as f32))),
            window_background: recommended_window_background(translucent),
            window_decorations: Some(unified_window_decorations()),
            icon: self.icon.clone(),
            ..Default::default()
        };

        *self.reopening.borrow_mut() = true;
        let reg_open = self.reg.clone();
        let platform_open = Arc::clone(&self.platform);
        let tracker_open = self.tracker.clone();
        let open_task = cx.open_window(window_opts, move |window, cx| {
            let sys_dark = window_appearance_is_dark(window.appearance());
            reg_open.settings.update(cx, |s, _| {
                s.system_is_dark = sys_dark;
            });
            {
                let sett_snap = reg_open.settings.read(cx).shell_settings.clone();
                let mut tmp = SettingsStore::new(sett_snap, Default::default());
                tmp.system_is_dark = sys_dark;
                sync_gpui_component_theme_from_settings(&tmp, Some(window), cx);
            }
            let scale = window.scale_factor().round().max(1.0) as i32;
            reg_open.set_display_info(
                DisplayInfo {
                    hz: detect_display_hz(cx),
                    model: String::new(),
                    scale,
                    full_hz_unlocked: true,
                },
                cx,
            );
            reg_open.set_window_focused(window.is_window_active());
            // Save full window bounds (`x, y, width, height, scale, maximized`) before closing or
            // hiding to tray so reopening restores the exact monitor placement and size.
            let reg_close = reg_open.clone();
            window.on_window_should_close(cx, move |window, cx| {
                actions::chat_draft::flush_thread_draft_now(cx);
                persist_main_window_bounds(&reg_close, window, cx);
                true
            });
            *tracker_open.borrow_mut() = Some(cx.new(|cx| {
                MainWindowTracker::new(reg_open.clone(), Arc::clone(&platform_open), window, cx)
            }));
            let shell = cx.new(|cx| RootShell::new(window, cx));
            cx.new(|cx| Root::new(shell, window, cx))
        });

        let main_win = self.main_win.clone();
        let tracker = self.tracker.clone();
        let reopening = self.reopening.clone();
        cx.spawn(async move |cx: &mut AsyncApp| match open_task.await {
            Ok(handle) => {
                *main_win.borrow_mut() = Some(handle);
                *reopening.borrow_mut() = false;
                if show_and_focus {
                    cx.update(|cx| cx.activate(true));
                }
            }
            Err(err) => {
                *tracker.borrow_mut() = None;
                *reopening.borrow_mut() = false;
                tracing::error!("Failed to open main GPUI window: {err:?}");
            }
        })
        .detach();
    }

    fn focus_or_reopen(&self, cx: &mut App) {
        let Some(handle) = *self.main_win.borrow() else {
            self.open(false, cx);
            return;
        };
        if handle
            .update(cx, |_, window, _| window.is_window_active())
            .unwrap_or(false)
        {
            return;
        }

        // On Linux/Wayland, GPUI lacks `window.activate_window()`, so minimized or occluded
        // windows cannot be raised. Save geometry and recreate a clean surface (preserving
        // `AppRegistry` stores) so Wayland maps and focuses it.
        #[cfg(target_os = "linux")]
        {
            *self.reopening.borrow_mut() = true;
            let _ = handle.update(cx, |_, window, cx| {
                persist_main_window_bounds(&self.reg, window, cx);
                window.remove_window();
            });
            *self.main_win.borrow_mut() = None;
            *self.tracker.borrow_mut() = None;
            *self.reopening.borrow_mut() = false;
            self.open(false, cx);
        }

        #[cfg(not(target_os = "linux"))]
        {
            if handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
            {
                cx.activate(true);
            } else {
                *self.main_win.borrow_mut() = None;
                *self.tracker.borrow_mut() = None;
                self.open(false, cx);
            }
        }
    }

    fn toggle(&self, cx: &mut App) {
        let Some(handle) = *self.main_win.borrow() else {
            self.open(false, cx);
            return;
        };
        let recently_deactivated = self
            .tracker
            .borrow()
            .as_ref()
            .and_then(|ent| ent.read(cx).last_deactivated_at)
            .is_some_and(|t| t.elapsed() < TRAY_TOGGLE_FOCUS_GRACE);

        let Ok((is_active, is_visible)) = handle.update(cx, |_, window, _| {
            (window.is_window_active(), window.visibility().is_visible())
        }) else {
            *self.main_win.borrow_mut() = None;
            *self.tracker.borrow_mut() = None;
            self.open(false, cx);
            return;
        };

        if is_active || (is_visible && recently_deactivated) {
            let keep_in_tray = self.reg.settings.read(cx).shell_settings.minimize_to_tray
                && self.reg.tray_available();
            let _ = handle.update(cx, |_, window, cx| {
                persist_main_window_bounds(&self.reg, window, cx);
                if keep_in_tray {
                    window.remove_window();
                } else {
                    window.minimize_window();
                }
            });
            if keep_in_tray {
                *self.main_win.borrow_mut() = None;
                *self.tracker.borrow_mut() = None;
            }
            self.reg.set_window_focused(false);
        } else {
            self.focus_or_reopen(cx);
        }
    }

    fn quit(&self, cx: &mut App) {
        actions::chat_draft::flush_thread_draft_on_quit(cx);
        if let Some(handle) = *self.main_win.borrow() {
            let _ = handle.update(cx, |_, window, cx| {
                persist_main_window_bounds(&self.reg, window, cx);
            });
        }
        self.reg.mark_quitting();
        for win in cx.windows() {
            let _ = win.update(cx, |_, window, _| window.remove_window());
        }
        cx.quit();
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(120));
            std::process::exit(0);
        });
    }
}

/// Launch the GPUI desktop client with wired `ZaloEngine`, `PlatformServices`, and `AppRegistry`.
pub fn run(opts: CliOptions) {
    init_tracing(&opts);
    updater::ensure_tls_provider();

    let core_cfg = ZaloCoreConfig::from_env();
    let data_dir = paths::shell_data_dir();
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        app_log = %paths::app_log_path(&data_dir).display(),
        crash_log = %paths::crash_log_path(&data_dir).display(),
        "[boot] diagnostic log paths ready"
    );

    // Prevent duplicate GUI instances from contending on SQLCipher; bring running window forward.
    let pending_activate: Arc<
        std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<DomainEvent>>>,
    > = Arc::new(std::sync::Mutex::new(None));
    let activate_slot = Arc::clone(&pending_activate);
    let _single_instance = if !opts.self_test {
        match zaly_platform::single_instance::SingleInstanceGuard::acquire(
            &data_dir,
            Arc::new(move || {
                if let Ok(guard) = activate_slot.lock()
                    && let Some(tx) = guard.as_ref()
                {
                    let _ = tx.send(DomainEvent::System(
                        zalo_domain::events::SystemEvent::ShowMainWindow,
                    ));
                }
            }),
        ) {
            Ok(Some(guard)) => Some(guard),
            Ok(None) => {
                tracing::info!("[boot] existing Zaly instance activated — exiting duplicate");
                return;
            }
            Err(err) => {
                tracing::warn!("[boot] single-instance lock unavailable: {err}");
                None
            }
        }
    } else {
        None
    };

    let platform = Arc::new(PlatformServices::with_data_dir(
        data_dir.clone(),
        opts.app_config.clone(),
        core_cfg.clone(),
    ));
    let engine = Arc::new(
        ZaloEngine::new(
            data_dir,
            Arc::new(PlatformDiskSpace),
            core_cfg,
            opts.app_config.clone(),
        )
        .expect("failed to initialize ZaloEngine"),
    );

    // Keep Tokio runtime EnterGuard alive across the GPUI event loop so async/Tokio callers
    // running on the main thread never panic due to missing runtime context.
    let _tokio_guard = runtime::tokio_rt().enter();

    let events_tx = engine.events_tx();
    if let Ok(mut slot) = pending_activate.lock() {
        *slot = Some(events_tx.clone());
    }
    platform.set_event_sink(Arc::new(move |ev| {
        let _ = events_tx.send(DomainEvent::System(ev));
    }));
    platform.install();

    let boot_win = platform.startup_window_plan();
    let app_icon = image::load_from_memory(zaly_assets::branding::LOGO_PNG)
        .ok()
        .map(|im| Arc::new(im.to_rgba8()));

    // `QuitMode::Explicit`: required on Linux/macOS so closing the last window minimizes to tray
    // or remains docked on macOS rather than terminating; Zaly exits fully only on explicit Quit.
    let app = gpui_platform::application()
        .with_quit_mode(QuitMode::Explicit)
        .with_assets(ZalyAssets);
    app.on_reopen(|cx: &mut App| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned() {
            reg.overlay.update(cx, |_, cx| {
                cx.emit(AppEvent::FocusMainWindow);
            });
        }
    });
    app.run(move |cx: &mut App| {
            gpui_component::init(cx);
            load_ui_fonts(cx);
            load_emoji_font(&platform, cx);

            let initial_display = DisplayInfo {
                hz: detect_display_hz(cx),
                model: String::new(),
                scale: 1,
                full_hz_unlocked: true,
            };
            let reg = init_app_registry(
                Arc::clone(&engine),
                Arc::clone(&platform),
                initial_display,
                cx,
            );

            let (initial_theme, saved_custom_font) = {
                let s = &reg.settings.read(cx).shell_settings;
                (s.theme.clone(), s.ui_font_family.clone())
            };
            if let Some(fam) = saved_custom_font.filter(|f| {
                let t = f.trim();
                !t.is_empty() && !t.eq_ignore_ascii_case("Inter") && t != ".SystemUIFont"
            }) {
                actions::appearance::apply_ui_font_family(Some(fam), cx);
            }
            sync_gpui_component_theme(&initial_theme, None, cx);
            menus::install_app_menus(cx);
            #[cfg(not(target_os = "windows"))]
            {
                cx.observe(&reg.settings, |_, cx| menus::sync_app_menus(cx)).detach();
                cx.observe(&reg.overlay, |_, cx| menus::sync_app_menus(cx)).detach();
                cx.observe(&reg.info, |_, cx| menus::sync_app_menus(cx)).detach();
            }

            let main_win: Rc<RefCell<Option<WindowHandle<Root>>>> = Rc::new(RefCell::new(None));
            let main_tracker: Rc<RefCell<Option<Entity<MainWindowTracker>>>> =
                Rc::new(RefCell::new(None));
            let reopening_main: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
            let win_ctl = MainWindowCtl {
                reg: reg.clone(),
                platform: Arc::clone(&platform),
                boot_win: boot_win.clone(),
                icon: app_icon.clone(),
                main_win: main_win.clone(),
                tracker: main_tracker.clone(),
                reopening: reopening_main.clone(),
                opts: opts.clone(),
            };
            let incoming_mgr = Rc::new(IncomingWindowManager::new());

            let reg_sess = reg.clone();
            cx.subscribe(&reg_sess.session, move |_, ev: &AppEvent, cx| {
                if let AppEvent::LoggedInChanged(false) = ev {
                    reset_ui_globals(cx);
                }
            })
            .detach();

            let ctl_ev = win_ctl.clone();
            cx.subscribe(&reg.overlay, move |overlay, ev: &AppEvent, cx| match ev {
                AppEvent::StateChanged => {
                    if overlay.read(cx).toggle_main_window_pending
                        && overlay.update(cx, |o, _| o.take_toggle_main_window_request())
                    {
                        ctl_ev.toggle(cx);
                    }
                }
                AppEvent::FocusMainWindow => ctl_ev.focus_or_reopen(cx),
                AppEvent::OpenSettingsWindow(target_tab) => {
                    open_or_focus_settings_window(*target_tab, cx);
                }
                AppEvent::CloseSettingsWindow => close_settings_window(cx),
                AppEvent::SyncMediaViewerWindow => sync_media_viewer_window(cx),
                AppEvent::QuitApp => ctl_ev.quit(cx),
                _ => {}
            })
            .detach();

            let incoming_sub = incoming_mgr.clone();
            cx.subscribe(&reg.call, move |_, ev: &AppEvent, cx| match ev {
                AppEvent::SyncIncomingCallWindow(popup) => incoming_sub.sync(popup.clone(), cx),
                AppEvent::SyncActiveCallWindow(snap) => sync_active_call_window(snap.clone(), cx),
                _ => {}
            })
            .detach();

            event_pump::start_event_pump(cx);
            event_pump::start_periodic_refresh(cx);
            actions::updater::start_background_update_check(cx);
            actions::auth::boot_session(cx);

            {
                let main_win_closed = main_win.clone();
                let tracker_closed = main_tracker.clone();
                let reopening_closed = reopening_main.clone();
                let reg_closed = reg.clone();
                cx.on_window_closed(move |cx, win_id| {
                    let mut guard = main_win_closed.borrow_mut();
                    if guard.map(|h| h.window_id() == win_id).unwrap_or(false) {
                        *guard = None;
                        *tracker_closed.borrow_mut() = None;
                        reg_closed.set_window_focused(false);
                    }
                    drop(guard);

                    if *reopening_closed.borrow() {
                        return;
                    }

                    let keep_in_tray = cfg!(target_os = "macos")
                        || (reg_closed.settings.read(cx).shell_settings.minimize_to_tray
                            && reg_closed.tray_available());
                    if cx.windows().is_empty()
                        && (reg_closed.is_quitting() || !keep_in_tray)
                    {
                        actions::chat_draft::flush_thread_draft_on_quit(cx);
                        reg_closed.mark_quitting();
                        cx.quit();
                    } else if cx.windows().is_empty() {
                        let reg_tray = reg_closed.clone();
                        cx.spawn(async move |cx: &mut AsyncApp| {
                            cx.background_executor().timer(Duration::from_secs(45)).await;
                            cx.update(|cx| {
                                if cx.windows().is_empty() && !reg_tray.is_quitting() {
                                    MediaCache::trim_for_tray_on_app(cx);
                                    let dropped = MediaCache::flush_dropped_images(cx);
                                    reg_tray.shrink_db_memory();
                                    PlatformMemoryTrim.purge_allocator_memory();
                                    tracing::info!(
                                        "[ram] trimmed RAM while minimized to tray (drop_image={dropped}, db_shrink=true)"
                                    );
                                }
                            });
                        })
                        .detach();
                    }
                })
                .detach();
            }

            let shell_start_minimized = reg.settings.read(cx).shell_settings.start_minimized;
            let start_minimized = should_start_minimized(shell_start_minimized, &opts);
            if start_minimized && reg.tray_available() {
                tracing::info!("[boot] starting minimized to system tray");
            } else if start_minimized && cfg!(not(target_os = "macos")) {
                let ctl_boot = win_ctl.clone();
                cx.spawn(async move |cx: &mut AsyncApp| {
                    for _ in 0..TRAY_STARTUP_WAIT_MAX_STEPS {
                        cx.background_executor()
                            .timer(TRAY_STARTUP_WAIT_STEP)
                            .await;
                        let done = cx.update(|_| {
                            if ctl_boot.reg.is_quitting()
                                || ctl_boot.main_win.borrow().is_some()
                                || *ctl_boot.reopening.borrow()
                            {
                                return true;
                            }
                            if ctl_boot.reg.tray_available() {
                                tracing::info!("[boot] starting minimized to system tray");
                                return true;
                            }
                            false
                        });
                        if done {
                            return;
                        }
                    }
                    cx.update(|cx| {
                        if !ctl_boot.reg.is_quitting()
                            && ctl_boot.main_win.borrow().is_none()
                            && !*ctl_boot.reopening.borrow()
                        {
                            tracing::info!(
                                "[boot] tray unavailable for start_minimized; opening main window"
                            );
                            ctl_boot.open(true, cx);
                        }
                    });
                })
                .detach();
            } else {
                win_ctl.open(true, cx);
                if selftest::should_show_main_window(&opts) {
                    cx.activate(true);
                }
            }
        });

    drop(_tokio_guard);
}

#[cfg(test)]
#[path = "bootstrap_tests.rs"]
mod tests;
