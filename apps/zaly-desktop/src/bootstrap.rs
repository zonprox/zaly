//! GPUI application bootstrap: `ZaloEngine` & `PlatformServices` wiring, `AppRegistry`,
//! `RootShell`, call window synchronization, display refresh detection, and tray lifecycle.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::{
    App, AppContext, AsyncApp, Context, Entity, QuitMode, Subscription, Window, WindowBounds,
    WindowHandle, WindowOptions, px, size,
};
use gpui_component::Root;
use zalo_domain::config::ZaloCoreConfig;
use zalo_domain::events::DomainEvent;
use zalo_domain::model::settings::StartupWindowPlan;
use zalo_engine::ZaloEngine;
use zaly_platform::{PlatformDiskSpace, PlatformServices, paths, updater};
use zaly_state::{
    AppEvent, AppRegistry, DisplayInfo, SettingsStore, actions, event_pump, init_app_registry,
    runtime,
};
use zaly_ui::design::icons::ZalyAssets;
use zaly_ui::design::primitives::title_bar::{
    recommended_window_background, unified_titlebar_options, unified_window_decorations,
};
use zaly_ui::design::theme::{
    sync_gpui_component_theme, sync_gpui_component_theme_from_settings, window_appearance_is_dark,
};
use zaly_ui::{
    IncomingWindowManager, RootShell, close_screenshot_editor_window, close_settings_window,
    open_or_focus_settings_window, open_screenshot_editor_window, reset_ui_globals,
    sync_active_call_window, sync_media_viewer_window,
};

use crate::bootstrap_accounts::{rebind_instance_guard_for_profile, resolve_startup_primary_uid};
pub(crate) use crate::bootstrap_geometry::persist_main_window_bounds;
use crate::bootstrap_geometry::{
    active_monitor_hint, detect_display_hz, resolve_window_bounds, select_main_window_plan,
    should_start_minimized,
};
#[cfg(test)]
use crate::bootstrap_geometry::{
    clamp_chat_window_geometry, clamp_saved_window_rect, hz_from_refresh_secs,
    should_use_saved_chat_position,
};
use crate::cli::CliOptions;
use crate::{menus, selftest};

const TRAY_HIDE_TRIM_DEBOUNCE: Duration = Duration::from_secs(2);
const TRAY_STARTUP_WAIT_STEP: Duration = Duration::from_millis(25);
const TRAY_STARTUP_WAIT_MAX_STEPS: usize = 24;
const TRAY_TOGGLE_FOCUS_GRACE: Duration = Duration::from_millis(400);

struct MainWindowTracker {
    _vis_sub: Subscription,
    _act_sub: Subscription,
    last_deactivated_at: Option<std::time::Instant>,
}

impl MainWindowTracker {
    fn new(reg: AppRegistry, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg_vis = reg.clone();
        let vis_sub =
            cx.observe_window_visibility(window, move |_this, visibility, _window, _cx| {
                if visibility == gpui::WindowVisibility::Hidden {
                    reg_vis.set_window_focused(false);
                }
            });

        let act_sub = cx.observe_window_activation(window, move |this, window, cx| {
            let active = window.is_window_active();
            reg.set_window_focused(active);
            this.last_deactivated_at = if active {
                None
            } else {
                Some(std::time::Instant::now())
            };
            if active && reg.logged_in(cx) && !reg.session.read(cx).app_locked {
                let pending_active = {
                    let conv = reg.conversation.read(cx);
                    conv.active.as_ref().and_then(|tid| {
                        conv.threads
                            .iter()
                            .find(|th| {
                                th.id == *tid
                                    && (th.unread > 0
                                        || th.unread_mention
                                        || th.last_reaction.is_some())
                            })
                            .map(|_| tid.clone())
                    })
                };
                if let Some(tid) = pending_active {
                    zaly_state::actions::chat::clear_unread(&tid, cx);
                }
            }
        });

        Self {
            _vis_sub: vis_sub,
            _act_sub: act_sub,
            last_deactivated_at: None,
        }
    }
}

/// Convert refresh rate helpers are re-exported from `bootstrap_geometry`.
struct Plus7LogTimer;

impl tracing_subscriber::fmt::time::FormatTime for Plus7LogTimer {
    fn format_time(&self, w: &mut tracing_subscriber::fmt::format::Writer<'_>) -> std::fmt::Result {
        w.write_str(&zaly_platform::process::log_timestamp_now())
    }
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
            .with_timer(Plus7LogTimer)
            .with_target(false)
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file))
            .try_init();
        return;
    }
    let use_ansi = opts.app_config.stderr_log || opts.is_headless_self_test();
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_timer(Plus7LogTimer)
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
    tray_trim_gen: Arc<AtomicU64>,
    opts: CliOptions,
}

impl MainWindowCtl {
    fn open(&self, is_initial_boot: bool, cx: &mut App) {
        self.tray_trim_gen.fetch_add(1, Ordering::SeqCst);
        self.reg.set_hidden_in_tray(false, cx);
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
            *tracker_open.borrow_mut() =
                Some(cx.new(|cx| MainWindowTracker::new(reg_open.clone(), window, cx)));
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
        self.tray_trim_gen.fetch_add(1, Ordering::SeqCst);
        self.reg.set_hidden_in_tray(false, cx);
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

        let pending_token = self.platform.take_activation_token();
        #[cfg(target_os = "linux")]
        {
            if let Some(ref _tok) = pending_token {
                // Raise via Wayland `xdg_activation_v1` / X11 `_NET_ACTIVE_WINDOW` without
                // destroying the live GPUI surface when the notification daemon granted focus.
                let activated = handle
                    .update(cx, |_, window, _| {
                        window.activate_window();
                        window.is_window_active()
                    })
                    .unwrap_or(false);
                cx.activate(true);
                if activated {
                    return;
                }
            } else {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
                cx.activate(true);
                if handle
                    .update(cx, |_, window, _| window.is_window_active())
                    .unwrap_or(false)
                {
                    return;
                }
            }
            // Fallback when the compositor refuses focus transfer for a minimized/occluded
            // surface: persist geometry and remap a clean surface preserving `AppRegistry` stores.
            *self.reopening.borrow_mut() = true;
            let _ = handle.update(cx, |_, window, cx| {
                persist_main_window_bounds(&self.reg, window, cx);
                window.remove_window();
            });
            *self.main_win.borrow_mut() = None;
            *self.tracker.borrow_mut() = None;
            *self.reopening.borrow_mut() = false;
            self.open(true, cx);
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = pending_token;
            if handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
            {
                cx.activate(true);
            } else {
                *self.main_win.borrow_mut() = None;
                *self.tracker.borrow_mut() = None;
                self.open(true, cx);
            }
        }
    }

    fn hide(&self, cx: &mut App) {
        if let Some(handle) = *self.main_win.borrow() {
            let _ = handle.update(cx, |_, window, cx| {
                persist_main_window_bounds(&self.reg, window, cx);
                window.minimize_window();
            });
            self.reg.set_window_focused(false);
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
    let profile_target = opts.account_profile_target();
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        profile = ?profile_target,
        app_log = %paths::app_log_path(&data_dir).display(),
        crash_log = %paths::crash_log_path(&data_dir).display(),
        "[boot] diagnostic log paths ready"
    );

    // Prevent duplicate GUI instances from contending on SQLCipher; forward invite links or
    // bring the running profile window forward.
    let pending_activate: Arc<
        std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<DomainEvent>>>,
    > = Arc::new(std::sync::Mutex::new(None));
    let activate_slot = Arc::clone(&pending_activate);
    let open_link_slot = Arc::clone(&pending_activate);
    let single_instance_slot: Arc<
        std::sync::Mutex<Option<zaly_platform::single_instance::SingleInstanceGuard>>,
    > = Arc::new(std::sync::Mutex::new(None));
    if !opts.self_test {
        if let Some(ref invite_url) = opts.open_invite_url
            && zaly_platform::single_instance::try_send_open_link(
                &data_dir,
                &profile_target,
                invite_url,
            )
        {
            tracing::info!("[boot] delivered group invite link to running instance — exiting");
            return;
        }
        if matches!(
            profile_target,
            zalo_domain::model::auth::AccountProfileTarget::PrimaryOrDefault
        ) && let Some(primary_uid) = resolve_startup_primary_uid(&data_dir)
            && zaly_platform::single_instance::try_activate_profile(&data_dir, &primary_uid)
        {
            tracing::info!(
                uid = %primary_uid,
                "[boot] existing primary account instance activated — exiting duplicate"
            );
            return;
        }
        match zaly_platform::single_instance::SingleInstanceGuard::acquire_for_profile(
            &data_dir,
            &profile_target,
            Arc::new(move || {
                if let Ok(guard) = activate_slot.lock()
                    && let Some(tx) = guard.as_ref()
                {
                    let _ = tx.send(DomainEvent::System(
                        zalo_domain::events::SystemEvent::ShowMainWindow,
                    ));
                }
            }),
            Some(Arc::new(move |url| {
                if let Ok(guard) = open_link_slot.lock()
                    && let Some(tx) = guard.as_ref()
                {
                    let _ = tx.send(DomainEvent::System(
                        zalo_domain::events::SystemEvent::OpenGroupInvite { url },
                    ));
                }
            })),
        ) {
            Ok(Some(guard)) => {
                if let Ok(mut slot) = single_instance_slot.lock() {
                    *slot = Some(guard);
                }
            }
            Ok(None) => {
                tracing::info!("[boot] existing Zaly instance activated — exiting duplicate");
                return;
            }
            Err(err) => {
                tracing::warn!("[boot] single-instance lock unavailable: {err}");
            }
        }
    }

    let platform = Arc::new(PlatformServices::with_data_dir_and_profile(
        data_dir.clone(),
        profile_target.clone(),
        opts.app_config.clone(),
        core_cfg.clone(),
    ));
    let engine = Arc::new(
        ZaloEngine::new_with_profile(
            data_dir.clone(),
            Arc::new(PlatformDiskSpace),
            core_cfg,
            opts.app_config.clone(),
            profile_target,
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
    if let Some(ref invite_url) = opts.open_invite_url {
        let _ = events_tx.send(DomainEvent::System(
            zalo_domain::events::SystemEvent::OpenGroupInvite {
                url: invite_url.clone(),
            },
        ));
    }
    let events_tx_rebind = events_tx.clone();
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
    let single_inst_app = Arc::clone(&single_instance_slot);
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
        {
            let data_dir_switch = data_dir.clone();
            let switch_cb = Arc::new(move |uid: &str| {
                let clean = uid.trim();
                if clean.is_empty() {
                    return;
                }
                if zaly_platform::single_instance::try_activate_profile(&data_dir_switch, clean) {
                    return;
                }
                if let Ok(exe) = std::env::current_exe()
                    && let Err(err) = std::process::Command::new(exe)
                        .arg("--account")
                        .arg(clean)
                        .spawn()
                {
                    tracing::warn!("[accounts] failed spawning --account {clean}: {err}");
                }
            });
            let add_cb = Arc::new(move || {
                if let Ok(exe) = std::env::current_exe()
                    && let Err(err) = std::process::Command::new(exe).arg("--add-account").spawn()
                {
                    tracing::warn!("[accounts] failed spawning --add-account: {err}");
                }
            });
            reg.register_account_launcher(switch_cb, add_cb);
        }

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
            cx.observe(&reg.session, |_, cx| menus::sync_app_menus(cx))
                .detach();
            cx.observe(&reg.settings, |_, cx| menus::sync_app_menus(cx))
                .detach();
            cx.observe(&reg.overlay, |_, cx| menus::sync_app_menus(cx))
                .detach();
            cx.observe(&reg.info, |_, cx| menus::sync_app_menus(cx))
                .detach();
        }

        let main_win: Rc<RefCell<Option<WindowHandle<Root>>>> = Rc::new(RefCell::new(None));
        let main_tracker: Rc<RefCell<Option<Entity<MainWindowTracker>>>> =
            Rc::new(RefCell::new(None));
        let reopening_main: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let tray_trim_gen = Arc::new(AtomicU64::new(0));
        let win_ctl = MainWindowCtl {
            reg: reg.clone(),
            platform: Arc::clone(&platform),
            boot_win: boot_win.clone(),
            icon: app_icon.clone(),
            main_win: main_win.clone(),
            tracker: main_tracker.clone(),
            reopening: reopening_main.clone(),
            tray_trim_gen: Arc::clone(&tray_trim_gen),
            opts: opts.clone(),
        };
        let incoming_mgr = Rc::new(IncomingWindowManager::new());

        let reg_sess = reg.clone();
        let data_dir_sess = data_dir.clone();
        let is_add_account = opts.add_account;
        let is_self_test = opts.self_test;
        let single_inst_rebind = Arc::clone(&single_inst_app);
        cx.subscribe(&reg.session, move |_, ev: &AppEvent, cx| match ev {
            AppEvent::LoggedInChanged(false) => {
                reset_ui_globals(cx);
                if !is_self_test && !is_add_account && !reg_sess.is_quitting() {
                    if !rebind_instance_guard_for_profile(
                        &data_dir_sess,
                        &zalo_domain::model::auth::AccountProfileTarget::PrimaryOrDefault,
                        &single_inst_rebind,
                        &events_tx_rebind,
                    ) {
                        reg_sess.mark_quitting();
                        for win in cx.windows() {
                            let _ = win.update(cx, |_, window, _| window.remove_window());
                        }
                        cx.quit();
                        std::thread::spawn(|| {
                            std::thread::sleep(Duration::from_millis(80));
                            std::process::exit(0);
                        });
                        return;
                    }
                    reg_sess.sync_tray_accounts(cx);
                }
            }
            AppEvent::LoggedInChanged(true) if !is_self_test => {
                let uid = reg_sess.session.read(cx).effective_uid().trim().to_string();
                if uid.is_empty() {
                    return;
                }
                if !rebind_instance_guard_for_profile(
                    &data_dir_sess,
                    &zalo_domain::model::auth::AccountProfileTarget::Account(uid),
                    &single_inst_rebind,
                    &events_tx_rebind,
                ) {
                    reg_sess.mark_quitting();
                    for win in cx.windows() {
                        let _ = win.update(cx, |_, window, _| window.remove_window());
                    }
                    cx.quit();
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(80));
                        std::process::exit(0);
                    });
                    return;
                }
                reg_sess.sync_tray_accounts(cx);
            }
            _ => {}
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
            AppEvent::StartScreenshotCapture(mode) => {
                let hide_win = *mode == zalo_domain::model::CaptureMode::HideWindow;
                let hint = active_monitor_hint(*ctl_ev.main_win.borrow(), cx);
                if hide_win {
                    ctl_ev.hide(cx);
                }
                zaly_state::actions::screenshot::capture_monitor_and_open_editor(
                    hint, hide_win, cx,
                );
            }
            AppEvent::OpenScreenshotEditor {
                monitor,
                hide_was_active,
            } => {
                open_screenshot_editor_window(Arc::clone(monitor), *hide_was_active, cx);
            }
            AppEvent::RestoreAfterScreenshot => {
                close_screenshot_editor_window(cx);
                ctl_ev.focus_or_reopen(cx);
            }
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
            let tray_trim_gen_closed = Arc::clone(&tray_trim_gen);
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
                if cx.windows().is_empty() && (reg_closed.is_quitting() || !keep_in_tray) {
                    actions::chat_draft::flush_thread_draft_on_quit(cx);
                    reg_closed.mark_quitting();
                    cx.quit();
                } else if cx.windows().is_empty() {
                    reg_closed.set_hidden_in_tray(true, cx);
                    let trim_gen = tray_trim_gen_closed.fetch_add(1, Ordering::SeqCst) + 1;
                    let reg_tray = reg_closed.clone();
                    let trim_gen_ref = Arc::clone(&tray_trim_gen_closed);
                    cx.spawn(async move |cx: &mut AsyncApp| {
                        cx.background_executor()
                            .timer(TRAY_HIDE_TRIM_DEBOUNCE)
                            .await;
                        cx.update(|cx| {
                            if trim_gen_ref.load(Ordering::SeqCst) == trim_gen
                                && cx.windows().is_empty()
                                && !reg_tray.is_quitting()
                                && reg_tray.is_hidden_in_tray()
                            {
                                reg_tray.trim_for_tray_hide(cx);
                                tracing::info!("[ram] trimmed RAM after hiding to tray");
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
            reg.set_hidden_in_tray(true, cx);
            tracing::info!("[boot] starting minimized to system tray");
        } else if start_minimized && cfg!(not(target_os = "macos")) {
            let ctl_boot = win_ctl.clone();
            cx.spawn(async move |cx: &mut AsyncApp| {
                for _ in 0..TRAY_STARTUP_WAIT_MAX_STEPS {
                    cx.background_executor().timer(TRAY_STARTUP_WAIT_STEP).await;
                    let done = cx.update(|cx| {
                        if ctl_boot.reg.is_quitting()
                            || ctl_boot.main_win.borrow().is_some()
                            || *ctl_boot.reopening.borrow()
                        {
                            return true;
                        }
                        if ctl_boot.reg.tray_available() {
                            ctl_boot.reg.set_hidden_in_tray(true, cx);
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
    drop(single_instance_slot);
}

#[cfg(test)]
#[path = "bootstrap_tests.rs"]
mod tests;
