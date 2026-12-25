//! Keeps a saved Steam catalogue session connected without a manual Reconnect.
//!
//! The helper signs in only when asked. Before this policy, a host start or a dropped
//! Steam connection left the account disconnected until the owner pressed Reconnect.
//! The host now asks the helper to resume the saved session, with exponential backoff
//! that respects Steam's sign-in limit. Only a revoked or expired sign-in stops it.
use serde_json::Value;
use std::time::{Duration, Instant};

/// The first retry after a failed attempt.
pub const FIRST_RETRY: Duration = Duration::from_secs(30);
/// The longest wait between attempts.
pub const MAX_RETRY: Duration = Duration::from_secs(15 * 60);
/// The shortest wait after a failed attempt, even when the budget allows sooner.
pub const MIN_RETRY: Duration = Duration::from_secs(1);
/// A connection that lasted this long was healthy: the next drop starts a fresh backoff.
pub const STABLE: Duration = Duration::from_secs(5 * 60);

/// What the account looks like to the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Account {
    /// No saved session.
    SignedOut,
    /// A revoked or expired sign-in, or a changed account notice: only the owner can fix it.
    NeedsSignIn,
    Connected,
    /// A saved session that is not connected and can be resumed.
    Disconnected,
}

/// The account state from a helper `status`, `account.state` or `account.resume` reply.
pub fn account(state: &Value) -> Account {
    if state["session_saved"] != true {
        Account::SignedOut
    } else if state["needs_sign_in"] == true || state["consent_required"] == true {
        Account::NeedsSignIn
    } else if state["authenticated"] == true {
        Account::Connected
    } else {
        Account::Disconnected
    }
}

/// The wait after `failures` consecutive failed attempts: 30 s doubling to 15 min, plus up
/// to a fifth more as jitter (`jitter` in 0..1), never past 15 min.
pub fn retry_delay(failures: u32, jitter: f64) -> Duration {
    if failures == 0 {
        return Duration::ZERO;
    }
    let base = FIRST_RETRY
        .saturating_mul(1u32 << failures.saturating_sub(1).min(10))
        .min(MAX_RETRY);
    base.mul_f64(1. + 0.2 * jitter.clamp(0., 1.)).min(MAX_RETRY)
}

/// The retry cap when the keyring is locked or missing: it costs no Steam sign-in budget.
pub const KEYRING_RETRY: Duration = Duration::from_secs(120);
/// Consecutive keyring failures before the card names the cause.
pub const KEYRING_REPORT_AFTER: u32 = 3;

/// Whether the native core is busy for a game. Fails closed: only a missing coordinator
/// socket (no coordinator) or a reply proving no active lease counts as idle.
pub fn core_busy(game_active: bool, socket_exists: bool, status: anyhow::Result<Value>) -> bool {
    if game_active {
        return true;
    }
    match status {
        Ok(status) => status["active_lease"] != false,
        // An erroring, stale or silent coordinator may be in the middle of a launch.
        Err(_) => socket_exists,
    }
}

/// One account's reconnect state. The host calls `observe` on every check, `due` to decide,
/// then `begin` and `succeeded` or `failed` around the one attempt it makes.
#[derive(Debug, Default)]
pub struct ReconnectPolicy {
    last: Option<Account>,
    failures: u32,
    next_at: Option<Instant>,
    connected_since: Option<Instant>,
    in_flight: bool,
    keyring_failures: u32,
}

impl ReconnectPolicy {
    pub fn observe(&mut self, account: Account, now: Instant, jitter: f64) {
        match account {
            Account::SignedOut | Account::NeedsSignIn => {
                self.failures = 0;
                self.keyring_failures = 0;
                self.next_at = None;
                self.connected_since = None;
            }
            Account::Connected => {
                self.keyring_failures = 0;
                let since = *self.connected_since.get_or_insert(now);
                if now.duration_since(since) >= STABLE {
                    self.failures = 0;
                }
            }
            Account::Disconnected => {
                if let Some(since) = self.connected_since.take() {
                    // A drop. A healthy connection reconnects at once; one that keeps
                    // dropping backs off like a failed attempt.
                    if now.duration_since(since) >= STABLE {
                        self.failures = 0;
                        self.next_at = Some(now);
                    } else {
                        self.failures = self.failures.saturating_add(1);
                        self.next_at = Some(now + retry_delay(self.failures, jitter));
                    }
                }
            }
        }
        self.last = Some(account);
    }
    /// Whether to attempt now. `core_busy`: the session coordinator holds the native core
    /// for a game being launched or played.
    pub fn due(&self, now: Instant, core_busy: bool) -> bool {
        self.last == Some(Account::Disconnected)
            && !self.in_flight
            && !core_busy
            && self.next_at.is_none_or(|at| now >= at)
    }
    /// A failure that costs no Steam sign-in budget (a locked or missing keyring): the
    /// same backoff, never longer than `cap`. Counted so the card can name the cause.
    pub fn failed_capped(&mut self, now: Instant, cap: Duration, jitter: f64) {
        self.in_flight = false;
        self.failures = self.failures.saturating_add(1);
        self.keyring_failures = self.keyring_failures.saturating_add(1);
        self.next_at = Some(now + retry_delay(self.failures, jitter).min(cap));
    }
    /// The last few attempts all failed on the keyring.
    pub fn keyring_locked(&self) -> bool {
        self.keyring_failures >= KEYRING_REPORT_AFTER
    }
    /// The next check may attempt at once (an explicit owner retry).
    pub fn retry_now(&mut self) {
        self.next_at = None;
    }
    pub fn begin(&mut self) {
        self.in_flight = true;
    }
    pub fn succeeded(&mut self, account: Account, now: Instant, jitter: f64) {
        self.in_flight = false;
        self.keyring_failures = 0;
        self.next_at = None;
        self.observe(account, now, jitter);
    }
    /// `retry_after`: the wait Steam or the sign-in budget asked for, if any. It replaces the
    /// backoff: the helper's budget already paces sign-ins, and a refusal it answers costs
    /// no Steam sign-in. The floor keeps a zero wait from becoming a tight loop.
    pub fn failed(&mut self, now: Instant, retry_after: Option<Duration>, jitter: f64) {
        self.in_flight = false;
        self.keyring_failures = 0;
        self.failures = self.failures.saturating_add(1);
        let wait = retry_after.map_or_else(
            || retry_delay(self.failures, jitter),
            |wait| wait.max(MIN_RETRY),
        );
        self.next_at = Some(now + wait);
    }
    /// When the next attempt may start, for logs and tests.
    pub fn next_attempt(&self) -> Option<Instant> {
        self.next_at
    }
}

/// A jitter fraction in 0..1 from the process's random hasher keys; no extra dependency.
pub fn jitter() -> f64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    (hasher.finish() >> 11) as f64 / (1u64 << 53) as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const S: fn(u64) -> Duration = Duration::from_secs;

    #[test]
    fn backoff_starts_at_30_seconds_doubles_and_caps_at_15_minutes() {
        assert_eq!(retry_delay(1, 0.), S(30));
        assert_eq!(retry_delay(2, 0.), S(60));
        assert_eq!(retry_delay(3, 0.), S(120));
        assert_eq!(retry_delay(5, 0.), S(480));
        assert_eq!(retry_delay(6, 0.), S(900));
        assert_eq!(retry_delay(40, 0.), S(900));
        assert_eq!(retry_delay(u32::MAX, 1.), S(900));
    }

    #[test]
    fn jitter_only_lengthens_the_wait_and_never_past_the_cap() {
        assert_eq!(retry_delay(1, 1.), S(36));
        assert!(retry_delay(1, 0.5) > S(30) && retry_delay(1, 0.5) < S(36));
        assert_eq!(retry_delay(6, 1.), S(900));
        for _ in 0..100 {
            let j = jitter();
            assert!((0. ..1.).contains(&j));
        }
    }

    #[test]
    fn a_saved_session_at_host_start_is_attempted_at_once_then_backs_off() {
        let t = Instant::now();
        let mut p = ReconnectPolicy::default();
        p.observe(Account::Disconnected, t, 0.);
        assert!(p.due(t, false));
        p.begin();
        assert!(!p.due(t, false), "one attempt in flight at a time");
        p.failed(t, None, 0.);
        p.observe(Account::Disconnected, t + S(29), 0.);
        assert!(!p.due(t + S(29), false));
        assert!(p.due(t + S(30), false));
        p.begin();
        p.failed(t + S(30), None, 0.);
        assert_eq!(p.next_attempt(), Some(t + S(90)));
    }

    #[test]
    fn steam_retry_after_is_honoured_over_the_backoff() {
        let t = Instant::now();
        let mut p = ReconnectPolicy::default();
        p.observe(Account::Disconnected, t, 0.);
        p.begin();
        p.failed(t, Some(S(240)), 0.);
        assert_eq!(p.next_attempt(), Some(t + S(240)));
        p.observe(Account::Disconnected, t + S(239), 0.);
        assert!(!p.due(t + S(239), false));
        assert!(p.due(t + S(240), false));
        p.begin();
        p.failed(t + S(240), Some(S(2)), 0.);
        assert_eq!(
            p.next_attempt(),
            Some(t + S(242)),
            "the budget's shorter wait wins over the backoff"
        );
        p.begin();
        p.failed(t + S(242), Some(S(0)), 0.);
        assert_eq!(p.next_attempt(), Some(t + S(243)), "never a tight loop");
        p.begin();
        p.failed(t + S(243), None, 0.);
        assert_eq!(
            p.next_attempt(),
            Some(t + S(243 + 240)),
            "no wait asked: backoff"
        );
    }

    #[test]
    fn no_attempt_while_the_coordinator_holds_the_core() {
        let t = Instant::now();
        let mut p = ReconnectPolicy::default();
        p.observe(Account::Disconnected, t, 0.);
        assert!(!p.due(t, true));
        assert!(p.due(t + S(1), false));
    }

    #[test]
    fn a_revoked_sign_in_or_a_signed_out_account_is_never_attempted() {
        let t = Instant::now();
        for account in [Account::NeedsSignIn, Account::SignedOut, Account::Connected] {
            let mut p = ReconnectPolicy::default();
            p.observe(account, t, 0.);
            assert!(!p.due(t + S(3600), false), "{account:?}");
        }
    }

    #[test]
    fn a_drop_after_a_healthy_connection_reconnects_at_once() {
        let t = Instant::now();
        let mut p = ReconnectPolicy::default();
        p.observe(Account::Disconnected, t, 0.);
        p.begin();
        p.failed(t, None, 0.);
        p.begin();
        p.succeeded(Account::Connected, t + S(30), 0.);
        p.observe(Account::Connected, t + S(30) + STABLE, 0.);
        let drop = t + S(31) + STABLE;
        p.observe(Account::Disconnected, drop, 0.);
        assert!(p.due(drop, false));
    }

    #[test]
    fn a_connection_that_keeps_dropping_backs_off() {
        let t = Instant::now();
        let mut p = ReconnectPolicy::default();
        p.observe(Account::Disconnected, t, 0.);
        p.begin();
        p.succeeded(Account::Connected, t, 0.);
        p.observe(Account::Disconnected, t + S(10), 0.);
        assert_eq!(p.next_attempt(), Some(t + S(40)));
        assert!(!p.due(t + S(39), false));
        p.begin();
        p.succeeded(Account::Connected, t + S(40), 0.);
        p.observe(Account::Disconnected, t + S(50), 0.);
        assert_eq!(p.next_attempt(), Some(t + S(110)));
    }

    #[test]
    fn helper_state_maps_to_the_account() {
        assert_eq!(account(&json!({})), Account::SignedOut);
        assert_eq!(
            account(&json!({"session_saved":false,"authenticated":true})),
            Account::SignedOut
        );
        assert_eq!(
            account(&json!({"session_saved":true,"authenticated":true})),
            Account::Connected
        );
        assert_eq!(
            account(&json!({"session_saved":true,"authenticated":false})),
            Account::Disconnected
        );
        assert_eq!(
            account(&json!({"session_saved":true,"authenticated":false,"needs_sign_in":true})),
            Account::NeedsSignIn
        );
        assert_eq!(
            account(&json!({"session_saved":true,"consent_required":true})),
            Account::NeedsSignIn
        );
    }

    #[test]
    fn a_locked_keyring_retries_within_2_minutes_and_is_reported_after_3_failures() {
        let t = Instant::now();
        let mut p = ReconnectPolicy::default();
        p.observe(Account::Disconnected, t, 0.);
        for n in 1..=8u64 {
            p.begin();
            p.failed_capped(t, KEYRING_RETRY, 1.);
            assert!(p.next_attempt().unwrap() - t <= KEYRING_RETRY);
            assert_eq!(p.keyring_locked(), n >= 3, "after {n} failures");
        }
        p.begin();
        p.failed(t, None, 0.);
        assert!(
            !p.keyring_locked(),
            "another cause resets the keyring count"
        );
        p.failed_capped(t, KEYRING_RETRY, 0.);
        p.succeeded(Account::Connected, t, 0.);
        assert!(!p.keyring_locked());
    }

    #[test]
    fn the_core_counts_as_busy_unless_the_coordinator_proves_it_idle() {
        let idle = || Ok(json!({"active_lease": false}));
        assert!(!core_busy(false, false, idle()), "no coordinator");
        assert!(!core_busy(false, true, idle()));
        assert!(core_busy(true, true, idle()), "a game is playing");
        assert!(core_busy(false, true, Ok(json!({"active_lease": true}))));
        assert!(
            core_busy(false, true, Ok(json!({}))),
            "no answer about the lease"
        );
        assert!(core_busy(
            false,
            true,
            Err(anyhow::anyhow!("Steam session observation is stale"))
        ));
        assert!(core_busy(
            false,
            true,
            Err(anyhow::anyhow!("Steam session status timed out"))
        ));
        assert!(!core_busy(
            false,
            false,
            Err(anyhow::anyhow!("No such file"))
        ));
    }

    #[test]
    fn a_connection_by_any_path_clears_the_keyring_report() {
        let t = Instant::now();
        let mut p = ReconnectPolicy::default();
        p.observe(Account::Disconnected, t, 0.);
        for _ in 0..3 {
            p.begin();
            p.failed_capped(t, KEYRING_RETRY, 0.);
        }
        assert!(p.keyring_locked());
        // The owner pressed Reconnect, or a sign-in finished: the next check sees it.
        p.observe(Account::Connected, t + Duration::from_secs(1), 0.);
        assert!(!p.keyring_locked());
    }
}
