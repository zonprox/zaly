//! Scoped GPUI entity store for authentication, QR login, and active account identity.

use std::time::{Duration, Instant};

use gpui::EventEmitter;
use zalo_domain::model as domain;

use super::types::AppEvent;

pub const MAX_PASSCODE_FAIL_ATTEMPTS: u8 = 5;
pub const PASSCODE_LOCKOUT_SECS: u64 = 30;
pub const MAX_PASSCODE_LOCKOUT_SECS: u64 = 300;

#[derive(Debug)]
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
    pub registered_accounts: Vec<domain::auth::AccountProfileSummary>,
    pub can_add_account: bool,
}

impl Default for SessionStore {
    fn default() -> Self {
        Self {
            session_gen: 0,
            logged_in: false,
            account: String::new(),
            my_uid: String::new(),
            me: domain::MeProfile::default(),
            qr_image: None,
            qr_msg: String::new(),
            qr_err: false,
            qr_busy: false,
            qr_name: String::new(),
            qr_avatar: String::new(),
            logout_confirm: false,
            logout_wipe: false,
            app_lock_configured: false,
            app_locked: false,
            app_lock_busy: false,
            app_lock_err: String::new(),
            app_lock_failed_attempts: 0,
            app_lock_locked_until: None,
            registered_accounts: Vec::new(),
            can_add_account: true,
        }
    }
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

    /// Clear any accumulated failed passcode attempts and active lockout deadline.
    pub fn clear_passcode_lockout(&mut self) {
        self.app_lock_failed_attempts = 0;
        self.app_lock_locked_until = None;
    }

    /// Update the cached in-memory account profile list and derived `can_add_account` flag
    /// so UI renders never hit disk or `flock()`.
    pub fn set_registered_accounts(&mut self, accounts: Vec<domain::auth::AccountProfileSummary>) {
        self.can_add_account = accounts.len() < domain::auth::MAX_MULTI_ACCOUNTS;
        self.registered_accounts = accounts;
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

    #[test]
    fn set_registered_accounts_updates_cached_snapshot_and_preserves_across_reset() {
        let mut s = SessionStore::new(1);
        assert!(s.can_add_account);
        assert!(s.registered_accounts.is_empty());

        let two = vec![
            domain::auth::AccountProfileSummary {
                uid: "111".into(),
                display_name: "Alice".into(),
                ..Default::default()
            },
            domain::auth::AccountProfileSummary {
                uid: "222".into(),
                display_name: "Bob".into(),
                ..Default::default()
            },
        ];
        s.set_registered_accounts(two);
        assert_eq!(s.registered_accounts.len(), 2);
        assert!(s.can_add_account);

        let three = vec![
            domain::auth::AccountProfileSummary {
                uid: "111".into(),
                ..Default::default()
            },
            domain::auth::AccountProfileSummary {
                uid: "222".into(),
                ..Default::default()
            },
            domain::auth::AccountProfileSummary {
                uid: "333".into(),
                ..Default::default()
            },
        ];
        s.set_registered_accounts(three);
        assert_eq!(s.registered_accounts.len(), 3);
        assert!(!s.can_add_account);

        s.reset(2);
        assert_eq!(s.registered_accounts.len(), 3);
        assert!(!s.can_add_account);
    }
}
