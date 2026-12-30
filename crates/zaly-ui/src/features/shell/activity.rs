//! Capture-phase user activity sensor and auto-lock idle/sleep evaluation helpers.

use std::time::{Duration, SystemTime};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, AsyncApp, DispatchPhase, FileDropEvent, Global, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PinchEvent, ScrollEvent, canvas, px,
};
use zaly_state::{AppRegistry, actions};

/// Forward wall-clock jump threshold (seconds) indicating system suspend/resume.
pub(crate) const SLEEP_JUMP_LOCK_SECS: u64 = 45;

/// Check whether wall-clock time jumped forward by at least `threshold_secs` (sleep/resume).
pub(crate) fn wall_clock_jump_exceeded(
    prev_wall: SystemTime,
    now_wall: SystemTime,
    threshold_secs: u64,
) -> bool {
    now_wall
        .duration_since(prev_wall)
        .is_ok_and(|delta| delta >= Duration::from_secs(threshold_secs))
}

/// Evaluate whether auto-lock should engage based on monotonic user idle duration or sleep jump.
pub(crate) fn should_engage_auto_lock(
    idle_elapsed: Duration,
    prev_wall: SystemTime,
    now_wall: SystemTime,
    auto_lock_minutes: u16,
) -> bool {
    if auto_lock_minutes == 0 {
        return false;
    }
    let idle_limit = Duration::from_secs(u64::from(auto_lock_minutes) * 60);
    idle_elapsed >= idle_limit
        || wall_clock_jump_exceeded(prev_wall, now_wall, SLEEP_JUMP_LOCK_SECS)
}

/// Evaluate whether an auto-lock arming transition (disabled -> enabled, or timeout change)
/// should reset the idle clock instead of triggering an immediate lock.
pub(crate) fn should_reset_idle_on_arm_transition(
    prev_armed: bool,
    prev_mins: u16,
    now_armed: bool,
    now_mins: u16,
) -> bool {
    now_armed && (!prev_armed || prev_mins != now_mins)
}

/// App-scoped GPUI [`Global`] tracking wall-clock auto-lock state across tray hide/reopen.
pub(crate) struct ShellAutoLockGlobal {
    pub started: bool,
    pub last_wall_tick: SystemTime,
    pub last_auto_lock_armed: bool,
    pub last_auto_lock_minutes: u16,
}

impl Default for ShellAutoLockGlobal {
    fn default() -> Self {
        Self {
            started: false,
            last_wall_tick: SystemTime::now(),
            last_auto_lock_armed: false,
            last_auto_lock_minutes: 0,
        }
    }
}

impl Global for ShellAutoLockGlobal {}

pub(crate) fn reset_auto_lock_global(cx: &mut App) {
    if cx.has_global::<ShellAutoLockGlobal>() {
        let g = cx.global_mut::<ShellAutoLockGlobal>();
        g.last_wall_tick = SystemTime::now();
        g.last_auto_lock_armed = false;
        g.last_auto_lock_minutes = 0;
    }
}

pub(crate) fn note_unlocked_or_login_wall_tick(cx: &mut App) {
    let g = cx.default_global::<ShellAutoLockGlobal>();
    g.last_wall_tick = SystemTime::now();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutoLockDecision {
    LockNow,
    TouchIdle,
    NoOp,
}

/// Pure evaluation for each auto-lock watchdog tick:
/// sleep jumps ALWAYS lock immediately even during an arming/rearm transition or active call.
pub(crate) fn evaluate_auto_lock_tick(
    armed: bool,
    in_call: bool,
    rearm: bool,
    idle_elapsed: Duration,
    prev_wall: SystemTime,
    now_wall: SystemTime,
    auto_lock_minutes: u16,
) -> AutoLockDecision {
    if !armed {
        return AutoLockDecision::NoOp;
    }
    if wall_clock_jump_exceeded(prev_wall, now_wall, SLEEP_JUMP_LOCK_SECS) {
        return AutoLockDecision::LockNow;
    }
    if in_call || rearm {
        return AutoLockDecision::TouchIdle;
    }
    if should_engage_auto_lock(idle_elapsed, prev_wall, now_wall, auto_lock_minutes) {
        AutoLockDecision::LockNow
    } else {
        AutoLockDecision::NoOp
    }
}

fn is_active_call_for_autolock(reg: &AppRegistry, cx: &App) -> bool {
    let c = reg.call.read(cx);
    let active_1v1 = c.call_state.as_ref().is_some_and(|cs| {
        matches!(
            cs.state.as_str(),
            "calling" | "outgoing" | "connecting" | "connected"
        )
    });
    let active_group = c.group_call.as_ref().is_some_and(|gc| {
        matches!(
            gc.state.as_str(),
            "calling" | "connecting" | "active" | "connected"
        )
    });
    active_1v1 || active_group
}

/// Engage screen lock immediately if idle or sleep-jump threshold has already elapsed on window open.
pub(crate) fn engage_lock_if_due_on_open(reg: &AppRegistry, cx: &mut App) {
    let (logged_in, locked, configured) = {
        let s = reg.session.read(cx);
        (s.logged_in, s.app_locked, s.app_lock_configured)
    };
    let mins = reg.settings.read(cx).shell_settings.auto_lock_minutes;
    let now_wall = SystemTime::now();
    let prev_wall = cx.default_global::<ShellAutoLockGlobal>().last_wall_tick;
    let in_call = is_active_call_for_autolock(reg, cx);
    let armed = logged_in && !locked && configured && mins > 0;
    if armed
        && (wall_clock_jump_exceeded(prev_wall, now_wall, SLEEP_JUMP_LOCK_SECS)
            || (!in_call
                && should_engage_auto_lock(reg.user_idle_elapsed(), prev_wall, now_wall, mins)))
    {
        actions::privacy::lock_app_now(cx);
    } else if !locked {
        reg.touch_user_activity();
        cx.default_global::<ShellAutoLockGlobal>().last_wall_tick = now_wall;
    }
}

/// Record user activity unless the app is locked or the armed auto-lock timeout/sleep jump
/// has already expired (in which case engage the lock immediately instead of resetting idle).
/// Returns `true` when the session is logged in, unlocked, and activity was recorded.
pub(crate) fn record_user_activity_or_lock(reg: &AppRegistry, cx: &mut App) -> bool {
    let (logged_in, locked, configured) = {
        let s = reg.session.read(cx);
        (s.logged_in, s.app_locked, s.app_lock_configured)
    };
    if locked {
        return false;
    }
    let mins = reg.settings.read(cx).shell_settings.auto_lock_minutes;
    let armed = logged_in && configured && mins > 0;
    if armed {
        let now_wall = SystemTime::now();
        let prev_wall = cx.default_global::<ShellAutoLockGlobal>().last_wall_tick;
        let sleep_jump = wall_clock_jump_exceeded(prev_wall, now_wall, SLEEP_JUMP_LOCK_SECS);
        let in_call = is_active_call_for_autolock(reg, cx);
        if sleep_jump
            || (!in_call
                && should_engage_auto_lock(reg.user_idle_elapsed(), prev_wall, now_wall, mins))
        {
            actions::privacy::lock_app_now(cx);
            return false;
        }
    }
    reg.touch_user_activity();
    logged_in
}

/// Start the single app-scoped auto-lock watchdog (persists across main-window tray hide/reopen).
pub(crate) fn ensure_auto_lock_watchdog(cx: &mut App) {
    let already_started = {
        let g = cx.default_global::<ShellAutoLockGlobal>();
        if g.started {
            true
        } else {
            g.started = true;
            g.last_wall_tick = SystemTime::now();
            false
        }
    };
    if already_started {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let keep_going = cx.update(|cx| {
                let Some(reg) = AppRegistry::try_get(cx).cloned() else {
                    return false;
                };
                if reg.is_quitting() {
                    return false;
                }
                let now_wall = SystemTime::now();
                let (prev_wall, prev_armed, prev_mins) = {
                    let g = cx.default_global::<ShellAutoLockGlobal>();
                    let prev = (
                        g.last_wall_tick,
                        g.last_auto_lock_armed,
                        g.last_auto_lock_minutes,
                    );
                    g.last_wall_tick = now_wall;
                    prev
                };

                let (logged_in, locked, configured) = {
                    let s = reg.session.read(cx);
                    (s.logged_in, s.app_locked, s.app_lock_configured)
                };
                let mins = reg.settings.read(cx).shell_settings.auto_lock_minutes;
                let armed = logged_in && !locked && configured && mins > 0;
                if armed {
                    let rearm =
                        should_reset_idle_on_arm_transition(prev_armed, prev_mins, true, mins);
                    {
                        let g = cx.default_global::<ShellAutoLockGlobal>();
                        g.last_auto_lock_armed = true;
                        g.last_auto_lock_minutes = mins;
                    }
                    let in_call = is_active_call_for_autolock(&reg, cx);
                    match evaluate_auto_lock_tick(
                        true,
                        in_call,
                        rearm,
                        reg.user_idle_elapsed(),
                        prev_wall,
                        now_wall,
                        mins,
                    ) {
                        AutoLockDecision::LockNow => actions::privacy::lock_app_now(cx),
                        AutoLockDecision::TouchIdle => reg.touch_user_activity(),
                        AutoLockDecision::NoOp => {}
                    }
                } else {
                    let g = cx.default_global::<ShellAutoLockGlobal>();
                    g.last_auto_lock_armed = false;
                    g.last_auto_lock_minutes = mins;
                }
                true
            });
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}

/// Zero-size capture-phase window sensor painted first inside [`super::root::RootShell`] so every
/// pointer, scroll, pinch, or file-drop interaction refreshes [`AppRegistry::touch_user_activity`]
/// before any `.occlude()` overlay, `deferred(...)` modal, or child `stop_propagation()` can
/// swallow it.
pub(crate) fn render_activity_sensor(reg: AppRegistry) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let r_move = reg.clone();
            window.on_mouse_event(move |_: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    record_user_activity_or_lock(&r_move, cx);
                }
            });
            let r_down = reg.clone();
            window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    record_user_activity_or_lock(&r_down, cx);
                }
            });
            let r_up = reg.clone();
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    record_user_activity_or_lock(&r_up, cx);
                }
            });
            let r_scroll = reg.clone();
            window.on_mouse_event(move |_: &ScrollEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    record_user_activity_or_lock(&r_scroll, cx);
                }
            });
            let r_pinch = reg.clone();
            window.on_mouse_event(move |_: &PinchEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    record_user_activity_or_lock(&r_pinch, cx);
                }
            });
            let r_drop = reg.clone();
            window.on_mouse_event(move |_: &FileDropEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    record_user_activity_or_lock(&r_drop, cx);
                }
            });
        },
    )
    .absolute()
    .size(px(0.0))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wall_clock_sleep_jump_thresholds_and_backward_clock_jumps() {
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);

        // 44s forward jump is below the 45s sleep threshold.
        let t44 = base + Duration::from_secs(44);
        assert!(!wall_clock_jump_exceeded(base, t44, SLEEP_JUMP_LOCK_SECS));
        assert!(!should_engage_auto_lock(
            Duration::from_secs(5),
            base,
            t44,
            5,
        ));

        // 45s and 3600s forward jumps trigger auto-lock when auto_lock_minutes > 0.
        let t45 = base + Duration::from_secs(45);
        assert!(wall_clock_jump_exceeded(base, t45, SLEEP_JUMP_LOCK_SECS));
        assert!(should_engage_auto_lock(
            Duration::from_secs(5),
            base,
            t45,
            5,
        ));

        let t3600 = base + Duration::from_secs(3600);
        assert!(wall_clock_jump_exceeded(base, t3600, SLEEP_JUMP_LOCK_SECS));
        assert!(should_engage_auto_lock(
            Duration::from_secs(0),
            base,
            t3600,
            1,
        ));

        // Backward clock jump (-10s) must never panic or false-lock.
        let t_back = base - Duration::from_secs(10);
        assert!(!wall_clock_jump_exceeded(
            base,
            t_back,
            SLEEP_JUMP_LOCK_SECS,
        ));
        assert!(!should_engage_auto_lock(
            Duration::from_secs(5),
            base,
            t_back,
            5,
        ));

        // auto_lock_minutes == 0 disables both idle and sleep-jump auto-lock.
        assert!(!should_engage_auto_lock(
            Duration::from_secs(3600),
            base,
            t3600,
            0,
        ));

        // Normal idle expiry still locks even without a wall-clock jump.
        assert!(should_engage_auto_lock(
            Duration::from_secs(300),
            base,
            t44,
            5,
        ));

        // 1s below 5-minute idle limit and 0s wall delta must not lock.
        assert!(!wall_clock_jump_exceeded(base, base, SLEEP_JUMP_LOCK_SECS));
        assert!(!should_engage_auto_lock(
            Duration::from_secs(299),
            base,
            base,
            5,
        ));
    }

    #[test]
    fn arm_transition_resets_idle_when_enabling_or_changing_timeout() {
        // Enabling auto-lock (unarmed -> armed) resets idle clock.
        assert!(should_reset_idle_on_arm_transition(false, 0, true, 1));
        assert!(should_reset_idle_on_arm_transition(false, 5, true, 5));
        // Changing timeout (e.g., 15m -> 1m) resets idle clock so it never locks immediately.
        assert!(should_reset_idle_on_arm_transition(true, 15, true, 1));
        // Steady-state armed with unchanged minutes does NOT reset idle clock.
        assert!(!should_reset_idle_on_arm_transition(true, 5, true, 5));
        // Disarmed state never requests a reset.
        assert!(!should_reset_idle_on_arm_transition(true, 5, false, 0));
    }

    #[test]
    fn sleep_jump_locks_even_during_rearm_transition() {
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let resumed = base + Duration::from_secs(60);
        // Even when rearm == true (initial 5s arming window), a >= 45s sleep jump must lock.
        assert_eq!(
            evaluate_auto_lock_tick(true, false, true, Duration::ZERO, base, resumed, 5),
            AutoLockDecision::LockNow
        );
        // Without a sleep jump, rearm touches idle clock so timer starts cleanly.
        assert_eq!(
            evaluate_auto_lock_tick(
                true,
                false,
                true,
                Duration::from_secs(600),
                base,
                base + Duration::from_secs(5),
                5
            ),
            AutoLockDecision::TouchIdle
        );
    }
}
