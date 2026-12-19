//! Scoped GPUI entity store for authentication, QR login, and active account identity.

use std::time::{Duration, Instant};

use gpui::EventEmitter;
use zalo_domain::model as domain;

use super::types::AppEvent;

pub const MAX_PASSCODE_FAIL_ATTEMPTS: u8 = 5;
pub const PASSCODE_LOCKOUT_SECS: u64 = 30;
pub const MAX_PASSCODE_LOCKOUT_SECS: u64 = 300;

#[derive(Debug, Default)]
pub struct SessionStore {
    pub session_gen: u64,
    pub logged_in: bool,
    pub account: String,
    pub my_uid: String,
    pub me: domain::MeProfile,
    pub qr_image: Option<String>,
    pub qr_msg: String,
    pub qr_err: bool,
    pub qr_busy: bool,
    pub qr_name: String,
    pub qr_avatar: String,
    pub logout_confirm: bool,
    pub logout_wipe: bool,
    pub app_lock_configured: bool,
    pub app_locked: bool,
    pub app_lock_busy: bool,
    pub app_lock_err: String,
    pub app_lock_failed_attempts: u8,
    pub app_lock_locked_until: Option<Instant>,
}

impl EventEmitter<AppEvent> for SessionStore {}

impl SessionStore {
    pub fn new(session_gen: u64) -> Self {
        Self {
            session_gen,
            ..Self::default()
        }
    }

    pub fn effective_uid(&self) -> &str {
        if !self.my_uid.trim().is_empty() {
            &self.my_uid
        } else {
            &self.me.uid
        }
    }

    pub fn matches_guard(&self, expected_gen: u64, expected_uid: Option<&str>) -> bool {
        if !self.logged_in || self.session_gen != expected_gen {
            return false;
        }
        match expected_uid {
            Some(uid) if !uid.is_empty() => self.effective_uid() == uid,
            _ => true,
        }
    }

    /// Remaining brute-force passcode lockout cooldown in whole seconds (ceiling `1..=30`), or `0`.
    pub fn app_lock_cooldown_remaining_secs(&self, now: Instant) -> u64 {
        match self.app_lock_locked_until {
            Some(until) if until > now => {
                let ms = until.saturating_duration_since(now).as_millis() as u64;
                (ms.saturating_add(999) / 1000).max(1)
            }
            _ => 0,
        }
    }

    /// Record a failed passcode verification attempt; activates an escalating lockout
    /// (`30 -> 60 -> 120 -> 240 -> 300` seconds) starting on the 5th failure without resetting
    /// `app_lock_failed_attempts` until explicit verification success (`clear_passcode_lockout`).
    pub fn record_passcode_failure(&mut self, now: Instant) -> u64 {
        self.app_lock_failed_attempts = self.app_lock_failed_attempts.saturating_add(1);
        if self.app_lock_failed_attempts >= MAX_PASSCODE_FAIL_ATTEMPTS {
            let over = (self.app_lock_failed_attempts - MAX_PASSCODE_FAIL_ATTEMPTS).min(4) as u32;
            let secs = PASSCODE_LOCKOUT_SECS
                .saturating_mul(1u64 << over)
                .min(MAX_PASSCODE_LOCKOUT_SECS);
            self.app_lock_locked_until = Some(now + Duration::from_secs(secs));
            secs
        } else {
            0
        }
    }

    /// Mirror persisted SQLCipher app-lock lockout state onto the store without shortening
    /// a stricter local deadline.
    pub fn sync_passcode_lockout(
        &mut self,
        failed_attempts: u32,
        locked_until_ms: Option<i64>,
        now: Instant,
        now_ms: i64,
    ) {
        self.app_lock_failed_attempts = failed_attempts.min(u8::MAX as u32) as u8;
        if let Some(until_ms) = locked_until_ms
            && until_ms > now_ms
        {
            let rem_ms = (until_ms - now_ms) as u64;
            let candidate = now + Duration::from_millis(rem_ms);
            self.app_lock_locked_until = match self.app_lock_locked_until {
                Some(prev) if prev > candidate => Some(prev),
                _ => Some(candidate),
            };
        } else if failed_attempts < MAX_PASSCODE_FAIL_ATTEMPTS as u32 {
            self.app_lock_locked_until = None;
        }
    }

    /// Clear any accumulated failed passcode attempts and active lockout deadline.
    pub fn clear_passcode_lockout(&mut self) {
        self.app_lock_failed_attempts = 0;
        self.app_lock_locked_until = None;
    }

    /// Reset all session & profile state while bumping `session_gen` to invalidate stale tasks.
    pub fn reset(&mut self, engine_session_gen: u64) {
        self.session_gen = self.session_gen.wrapping_add(1).max(engine_session_gen);
        self.logged_in = false;
        self.account.clear();
        self.my_uid.clear();
        self.me = domain::MeProfile::default();
        self.qr_image = None;
        self.qr_msg.clear();
        self.qr_err = false;
        self.qr_busy = false;
        self.qr_name.clear();
        self.qr_avatar.clear();
        self.logout_confirm = false;
        self.logout_wipe = false;
        self.app_lock_configured = false;
        self.app_locked = false;
        self.app_lock_busy = false;
        self.app_lock_err.clear();
        self.clear_passcode_lockout();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_bumps_session_gen_and_clears_identity() {
        let mut s = SessionStore::new(1);
        let now = Instant::now();
        s.logged_in = true;
        s.my_uid = "1001".into();
        s.account = "uid 1001".into();
        s.qr_name = "Alice".into();
        s.logout_confirm = true;
        s.logout_wipe = true;
        s.app_lock_configured = true;
        s.app_locked = true;
        s.app_lock_busy = true;
        s.app_lock_err = "wrong".into();
        s.app_lock_failed_attempts = 3;
        s.app_lock_locked_until = Some(now + Duration::from_secs(30));
        assert!(s.matches_guard(1, Some("1001")));
        assert!(!s.matches_guard(1, Some("1002")));

        s.reset(3);
        assert_eq!(s.session_gen, 3);
        assert!(!s.logged_in);
        assert!(s.my_uid.is_empty());
        assert!(s.account.is_empty());
        assert!(s.qr_name.is_empty());
        assert!(!s.logout_confirm);
        assert!(!s.logout_wipe);
        assert!(!s.app_lock_configured);
        assert!(!s.app_locked);
        assert!(!s.app_lock_busy);
        assert!(s.app_lock_err.is_empty());
        assert_eq!(s.app_lock_failed_attempts, 0);
        assert!(s.app_lock_locked_until.is_none());
        assert_eq!(s.app_lock_cooldown_remaining_secs(now), 0);
        assert!(!s.matches_guard(1, Some("1001")));
    }

    #[test]
    fn passcode_lockout_escalates_on_consecutive_failures_with_ceiling_countdown() {
        let mut s = SessionStore::new(1);
        let t0 = Instant::now();

        for expected in 1..MAX_PASSCODE_FAIL_ATTEMPTS {
            assert_eq!(s.record_passcode_failure(t0), 0);
            assert_eq!(s.app_lock_failed_attempts, expected);
            assert!(s.app_lock_locked_until.is_none());
            assert_eq!(s.app_lock_cooldown_remaining_secs(t0), 0);
        }

        // 5th consecutive failure triggers 30s lockout without resetting failed_attempts.
        assert_eq!(s.record_passcode_failure(t0), PASSCODE_LOCKOUT_SECS);
        assert_eq!(s.app_lock_failed_attempts, MAX_PASSCODE_FAIL_ATTEMPTS);
        assert_eq!(s.app_lock_cooldown_remaining_secs(t0), 30);
        assert_eq!(
            s.app_lock_cooldown_remaining_secs(t0 + Duration::from_millis(1)),
            30
        );
        assert_eq!(
            s.app_lock_cooldown_remaining_secs(t0 + Duration::from_millis(1000)),
            29
        );
        assert_eq!(
            s.app_lock_cooldown_remaining_secs(t0 + Duration::from_millis(29_000)),
            1
        );
        assert_eq!(
            s.app_lock_cooldown_remaining_secs(t0 + Duration::from_millis(29_999)),
            1
        );
        assert_eq!(
            s.app_lock_cooldown_remaining_secs(t0 + Duration::from_nanos(29_999_999_999)),
            1
        );
        assert_eq!(
            s.app_lock_cooldown_remaining_secs(t0 + Duration::from_secs(30)),
            0
        );
        assert_eq!(
            s.app_lock_cooldown_remaining_secs(t0 + Duration::from_secs(31)),
            0
        );

        // Post-cooldown failures immediately escalate: 60s -> 120s -> 240s -> 300s cap.
        let t1 = t0 + Duration::from_secs(31);
        assert_eq!(s.record_passcode_failure(t1), 60);
        assert_eq!(s.app_lock_failed_attempts, 6);

        let t2 = t1 + Duration::from_secs(61);
        assert_eq!(s.record_passcode_failure(t2), 120);
        assert_eq!(s.app_lock_failed_attempts, 7);

        let t3 = t2 + Duration::from_secs(121);
        assert_eq!(s.record_passcode_failure(t3), 240);
        assert_eq!(s.app_lock_failed_attempts, 8);

        let t4 = t3 + Duration::from_secs(241);
        assert_eq!(s.record_passcode_failure(t4), MAX_PASSCODE_LOCKOUT_SECS);
        assert_eq!(s.app_lock_failed_attempts, 9);
        assert_eq!(
            s.app_lock_cooldown_remaining_secs(t4),
            MAX_PASSCODE_LOCKOUT_SECS
        );

        // Clearing lockout removes both attempts and deadline.
        s.clear_passcode_lockout();
        assert_eq!(s.app_lock_failed_attempts, 0);
        assert!(s.app_lock_locked_until.is_none());
        assert_eq!(s.app_lock_cooldown_remaining_secs(t4), 0);
    }
}
