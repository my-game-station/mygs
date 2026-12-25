//! Durable native-core sign-in limits. A new helper process does not reset failures.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const WINDOW_MS: u64 = 300_000;
const MAX_ATTEMPTS: u32 = 6;
#[derive(Debug)]
pub(crate) struct RetryAfter {
    pub seconds: Option<u16>,
}
impl RetryAfter {
    fn for_wait(milliseconds: u64) -> Self {
        let seconds = milliseconds.div_ceil(1000);
        Self {
            seconds: (seconds <= 3600).then_some(seconds as u16),
        }
    }
}
impl std::fmt::Display for RetryAfter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.seconds {
            Some(seconds) => write!(
                f,
                "Steam sign-in is cooling down. Retry in {seconds} seconds"
            ),
            None => f.write_str("Steam sign-in is cooling down. Wait and retry"),
        }
    }
}
impl std::error::Error for RetryAfter {}
#[derive(Debug)]
pub(crate) struct SignInProgress;
impl std::fmt::Display for SignInProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Steam sign-in is already in progress. Wait for it to finish")
    }
}
impl std::error::Error for SignInProgress {}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct State {
    version: u32,
    generation: String,
    window_start: u64,
    attempts: u32,
    failures: u32,
    next_allowed: u64,
    rejected: bool,
    attempt_times: Vec<u64>,
}
#[derive(Clone, Copy)]
pub(crate) enum Outcome {
    Success,
    Temporary,
    RateLimited,
    Rejected,
    /// A warm-up's sign-in that was cut off or failed for a passing reason. It
    /// counts in the window and leaves only the short gap between two sign-ins, so the
    /// launch that follows signs in itself instead of meeting a warm-up's backoff.
    Abandoned,
    /// The core never got as far as sending the session to Steam (it did not start, or
    /// refused its layout or Cloud setup). No sign-in happened, so the row goes back to
    /// what it was: no failure, no backoff, no attempt in the window.
    NotSent,
}
/// A sign-in that meets a cooldown of at most this long waits it out.
const SHORT_COOLDOWN_MS: u64 = 3_000;
/// How long a sign-in refused by `begin` should wait and try once more: only the short
/// gap that follows another sign-in (a warm-up signs in just before a launch).
pub(crate) fn short_cooldown(error: &anyhow::Error) -> Option<std::time::Duration> {
    error
        .downcast_ref::<RetryAfter>()
        .and_then(|wait| wait.seconds)
        .filter(|seconds| u64::from(*seconds) * 1000 <= SHORT_COOLDOWN_MS)
        .map(|seconds| std::time::Duration::from_secs(seconds.into()))
}
pub(crate) struct Attempt {
    _lock: BudgetLock,
    path: PathBuf,
    state: State,
    /// The row before this attempt, restored by `Outcome::NotSent`.
    before: State,
    /// What a drop without `finish` records. `None` keeps the in-flight cooldown.
    /// Until `mark_sent`, a drop (a cancelled start) is `NotSent`.
    dropped: Option<Outcome>,
    /// What a drop records once the login has been sent.
    after_send: Option<Outcome>,
}
impl Drop for Attempt {
    fn drop(&mut self) {
        if let Some(outcome) = self.dropped.take() {
            let _ = now().and_then(|clock| self.finish_at(outcome, clock));
        }
    }
}
// Closing one descriptor does not release flock while a concurrent fork still
// holds the same open file description. Unlock every acquired path explicitly,
// including validation and cooldown errors before an Attempt is constructed.
struct BudgetLock(fs::File);
impl BudgetLock {
    fn acquire(file: fs::File) -> Result<Self> {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(SignInProgress.into());
        }
        Ok(Self(file))
    }
}
impl Drop for BudgetLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}
fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
impl Attempt {
    pub(crate) fn begin(root: &Path, account: &str, token: &str) -> Result<Self> {
        Self::begin_at(root, account, token, now()?)
    }
    fn begin_at(root: &Path, account: &str, token: &str, clock: u64) -> Result<Self> {
        ensure!(
            root.is_absolute()
                && account.len() == 17
                && account.bytes().all(|b| b.is_ascii_digit()),
            "Steam sign-in budget identity is invalid"
        );
        let dir = root.join("core-auth-budget");
        fs::create_dir_all(&dir)?;
        let meta = fs::symlink_metadata(&dir)?;
        ensure!(
            meta.is_dir()
                && !meta.file_type().is_symlink()
                && meta.uid() == unsafe { libc::geteuid() },
            "Steam sign-in budget directory is invalid"
        );
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(dir.join(format!("{account}.lock")))?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
            "Steam sign-in budget lock is invalid"
        );
        let lock = BudgetLock::acquire(file)?;
        let path = dir.join(format!("{account}.json"));
        let mut state: State = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(mut source) => {
                let meta = source.metadata()?;
                ensure!(
                    meta.is_file()
                        && meta.uid() == unsafe { libc::geteuid() }
                        && meta.mode() & 0o077 == 0
                        && meta.len() <= 4096,
                    "Steam sign-in budget is invalid"
                );
                let mut bytes = Vec::new();
                std::io::Read::by_ref(&mut source)
                    .take(4097)
                    .read_to_end(&mut bytes)?;
                ensure!(bytes.len() <= 4096, "Steam sign-in budget is too large");
                serde_json::from_slice(&bytes).context("Steam sign-in budget needs repair")?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => State {
                version: 1,
                ..Default::default()
            },
            Err(error) => return Err(error.into()),
        };
        ensure!(
            state.version == 1,
            "Steam sign-in budget version is invalid"
        );
        let generation = mygs_library::sha256_hex(token);
        if state.rejected && state.generation != generation {
            state.rejected = false;
            state.failures = 0;
            state.next_allowed = 0;
        }
        ensure!(
            !state.rejected,
            "Steam rejected the saved session. Sign out in Accounts, then sign in again"
        );
        // Upgrade the old fixed-window row conservatively. Fresh timestamps
        // form a rolling window, so a boundary cannot allow two quick bursts.
        let upgraded = state.attempt_times.is_empty() && state.attempts > 0;
        if upgraded {
            state.attempt_times = vec![clock; state.attempts.min(MAX_ATTEMPTS) as usize];
        }
        ensure!(
            state.attempt_times.len() <= MAX_ATTEMPTS as usize,
            "Steam sign-in budget needs repair"
        );
        state
            .attempt_times
            .retain(|time| time.saturating_add(WINDOW_MS) > clock);
        state.attempts = state.attempt_times.len().try_into()?;
        state.window_start = state.attempt_times.iter().min().copied().unwrap_or(clock);
        let cap_until = if state.attempts >= MAX_ATTEMPTS {
            state.window_start.saturating_add(WINDOW_MS)
        } else {
            0
        };
        let retry_at = state.next_allowed.max(cap_until);
        if clock < retry_at {
            let error = RetryAfter::for_wait(retry_at - clock);
            // Persist a one-time legacy normalization even when this click is
            // denied, otherwise every click would restart its conservative wait.
            if upgraded {
                Self {
                    _lock: lock,
                    path,
                    before: state.clone(),
                    state,
                    dropped: None,
                    after_send: None,
                }
                .persist()?;
            }
            return Err(error.into());
        }
        let before = state.clone();
        state.attempts += 1;
        state.attempt_times.push(clock);
        state.generation = generation;
        // Persist before network traffic. A crash keeps a conservative cooldown.
        state.next_allowed = clock.saturating_add(120_000);
        let attempt = Self {
            _lock: lock,
            path,
            state,
            before,
            dropped: Some(Outcome::NotSent),
            after_send: None,
        };
        attempt.persist()?;
        Ok(attempt)
    }
    /// A warm-up's attempt: cut off before `finish`, it leaves no in-flight cooldown.
    pub(crate) fn of_warmup(mut self) -> Self {
        self.after_send = Some(Outcome::Abandoned);
        self
    }
    /// Called just before the login goes to Steam: from here a drop costs the sign-in.
    pub(crate) fn mark_sent(&mut self) {
        self.dropped = self.after_send;
    }
    /// The core never had a connection to Steam, so the login it was given went nowhere.
    pub(crate) fn unsent(&mut self) {
        self.dropped = Some(Outcome::NotSent);
    }
    pub(crate) fn sent(&self) -> bool {
        !matches!(self.dropped, Some(Outcome::NotSent))
    }
    pub(crate) fn finish(mut self, outcome: Outcome) -> Result<()> {
        self.finish_at(outcome, now()?)
    }
    fn finish_at(&mut self, outcome: Outcome, clock: u64) -> Result<()> {
        self.dropped = None;
        if matches!(outcome, Outcome::NotSent) {
            self.state = self.before.clone();
            return self.persist();
        }
        self.state.rejected = matches!(outcome, Outcome::Rejected);
        if let Some(root) = self.path.parent().and_then(Path::parent) {
            mark_session_rejected(root, matches!(outcome, Outcome::Rejected), clock)?;
        }
        self.state.next_allowed = match outcome {
            Outcome::Success => {
                self.state.failures = 0;
                clock.saturating_add(SHORT_COOLDOWN_MS)
            }
            Outcome::Abandoned => clock.saturating_add(SHORT_COOLDOWN_MS),
            Outcome::NotSent => unreachable!("restored above"),
            Outcome::Rejected => {
                self.state.failures = self.state.failures.saturating_add(1);
                clock.saturating_add(30_000)
            }
            Outcome::Temporary | Outcome::RateLimited => {
                self.state.failures = self.state.failures.saturating_add(1);
                let delay = 30_000u64
                    .saturating_mul(1u64 << self.state.failures.saturating_sub(1).min(4))
                    .min(300_000);
                clock.saturating_add(if matches!(outcome, Outcome::RateLimited) {
                    delay.max(60_000)
                } else {
                    delay
                })
            }
        };
        self.persist()
    }
    fn persist(&self) -> Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        temp.write_all(&serde_json::to_vec(&self.state)?)?;
        temp.as_file().sync_all()?;
        temp.persist(&self.path)?;
        fs::File::open(self.path.parent().unwrap())?.sync_all()?;
        Ok(())
    }
}
/// Sign-ins a warm-up may count on: none while a cooldown longer than the short gap runs,
/// after a failed sign-in until one succeeds, while the session is rejected or when the
/// row cannot be read. Read only (a warm-up must leave a launch its sign-ins and
/// never adds to a backoff).
pub(crate) fn spare(root: &Path, account: &str) -> u32 {
    now().map_or(0, |clock| spare_at(root, account, clock))
}
/// A background Cloud retry may sign in only while a launch keeps two sign-ins after it
/// and no failure or cooldown is open.
pub(crate) fn background_may_sign_in(root: &Path, account: &str) -> bool {
    now().is_ok_and(|clock| spare_at(root, account, clock) > 2)
}
fn spare_at(root: &Path, account: &str, clock: u64) -> u32 {
    // A sign-in in flight shows as its cooldown, written before its traffic. The budget
    // lock is never taken here: probing it could refuse a launch's sign-in.
    let state: State = match crate::state_files::read_json(
        &root
            .join("core-auth-budget")
            .join(format!("{account}.json")),
        4096,
        true,
    ) {
        Ok(Some(state)) => state,
        Ok(None) => return MAX_ATTEMPTS,
        Err(_) => return 0,
    };
    if state.rejected
        || state.failures > 0
        || clock.saturating_add(SHORT_COOLDOWN_MS) < state.next_allowed
    {
        return 0;
    }
    let recent = if state.attempt_times.is_empty() {
        state.attempts.min(MAX_ATTEMPTS) as usize
    } else {
        state
            .attempt_times
            .iter()
            .filter(|time| time.saturating_add(WINDOW_MS) > clock)
            .count()
    };
    MAX_ATTEMPTS.saturating_sub(recent as u32)
}
const REJECTED_SESSION: &str = "rejected-session.json";
/// Routing fact: the last sign-in with the saved session was rejected.
/// A new sign-in replaces the session file, so its fingerprint no longer matches.
pub(crate) fn session_rejected(root: &Path) -> bool {
    let Ok(Some(preview)) = crate::credentials::preview_session(root) else {
        return false;
    };
    crate::state_files::read_json::<serde_json::Value>(
        &root.join("core-auth-budget").join(REJECTED_SESSION),
        4096,
        true,
    )
    .ok()
    .flatten()
    .is_some_and(|marker| marker["session"] == preview.fingerprint.as_str())
}
fn mark_session_rejected(root: &Path, rejected: bool, clock: u64) -> Result<()> {
    let path = root.join("core-auth-budget").join(REJECTED_SESSION);
    if !rejected {
        return match fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        };
    }
    let Some(preview) = crate::credentials::preview_session(root)? else {
        return Ok(());
    };
    crate::state_files::write_json(
        &path,
        &serde_json::json!({"session":preview.fingerprint,"rejectedAt":clock / 1000}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    const ACCOUNT: &str = "76561198000000000";
    fn saved_session(root: &Path, credential: char) {
        let path = root.join("session.json");
        fs::write(
            &path,
            format!(
                r#"{{"version":2,"steamId":"{ACCOUNT}","accountName":"owner","credentialRef":"{}"}}"#,
                credential.to_string().repeat(64)
            ),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    /// The core had no connection to Steam, and its replacement is cut off before it signs
    /// in: no sign-in happened, so the next launch meets no cooldown.
    #[test]
    fn a_login_that_reached_nobody_leaves_no_trace_when_its_retry_is_cut_off() {
        const ACCOUNT: &str = "76561198000000000";
        let root = tempfile::tempdir().unwrap();
        let mut attempt = Attempt::begin(root.path(), ACCOUNT, "token").unwrap();
        attempt.mark_sent();
        attempt.unsent();
        assert!(!attempt.sent());
        drop(attempt);
        assert_eq!(spare(root.path(), ACCOUNT), MAX_ATTEMPTS);
        assert!(Attempt::begin(root.path(), ACCOUNT, "token").is_ok());
    }
    #[test]
    fn a_rejected_sign_in_marks_only_the_session_it_used() {
        let root = tempfile::tempdir().unwrap();
        saved_session(root.path(), 'a');
        assert!(!session_rejected(root.path()));
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", 100_000).unwrap();
        attempt.finish_at(Outcome::Rejected, 100_001).unwrap();
        drop(attempt);
        assert!(session_rejected(root.path()));
        // Signing in again replaces the saved session, so the old rejection no longer applies.
        saved_session(root.path(), 'b');
        assert!(!session_rejected(root.path()));
        saved_session(root.path(), 'a');
        assert!(session_rejected(root.path()));
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "other", 200_000).unwrap();
        attempt.finish_at(Outcome::Success, 200_001).unwrap();
        assert!(!session_rejected(root.path()));
    }
    #[test]
    fn a_start_that_never_sent_the_session_leaves_the_row_as_it_was() {
        let root = tempfile::tempdir().unwrap();
        let row = |root: &Path| -> State {
            serde_json::from_slice(
                &fs::read(root.join(format!("core-auth-budget/{ACCOUNT}.json"))).unwrap(),
            )
            .unwrap()
        };
        // A baseline sign-in succeeded; the game's core then refuses its Cloud setup.
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", 1_000_000).unwrap();
        attempt.finish_at(Outcome::Success, 1_001_000).unwrap();
        drop(attempt);
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", 1_004_000).unwrap();
        attempt.finish_at(Outcome::NotSent, 1_004_200).unwrap();
        drop(attempt);
        let state = row(root.path());
        assert_eq!(
            (state.next_allowed, state.failures, state.attempts),
            (1_001_000 + SHORT_COOLDOWN_MS, 0, 1)
        );
        assert_eq!(state.attempt_times, [1_000_000]);
        // The retry signs in at once, and a warm-up may still count on its sign-ins.
        assert_eq!(spare_at(root.path(), ACCOUNT, 1_005_000), MAX_ATTEMPTS - 1);
        Attempt::begin_at(root.path(), ACCOUNT, "token", 1_005_000).unwrap();
        // The same refusal after the session was sent keeps its backoff.
        let other = tempfile::tempdir().unwrap();
        let mut attempt = Attempt::begin_at(other.path(), ACCOUNT, "token", 1_000_000).unwrap();
        attempt.finish_at(Outcome::Temporary, 1_000_200).unwrap();
        drop(attempt);
        assert!(Attempt::begin_at(other.path(), ACCOUNT, "token", 1_005_000).is_err());
    }
    #[test]
    fn spare_sign_ins_count_the_window_and_stop_at_a_cooldown() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(spare_at(root.path(), ACCOUNT, 1_000_000), MAX_ATTEMPTS);
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", 1_000_000).unwrap();
        // A sign-in in flight leaves nothing to spare.
        assert_eq!(spare_at(root.path(), ACCOUNT, 1_000_500), 0);
        attempt.finish_at(Outcome::Success, 1_001_000).unwrap();
        drop(attempt);
        // The short gap after a success is waited out, so it takes nothing away.
        assert_eq!(spare_at(root.path(), ACCOUNT, 1_002_000), MAX_ATTEMPTS - 1);
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", 1_010_000).unwrap();
        attempt.finish_at(Outcome::Temporary, 1_011_000).unwrap();
        drop(attempt);
        // After a failed sign-in nothing is spare, also once its backoff has run out and
        // its attempt has left the window: only a sign-in that succeeds brings it back.
        for clock in [1_040_000, 1_041_000, 1_011_000 + WINDOW_MS] {
            assert_eq!(spare_at(root.path(), ACCOUNT, clock), 0, "failed sign-in");
        }
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", 1_500_000).unwrap();
        attempt.finish_at(Outcome::Success, 1_501_000).unwrap();
        drop(attempt);
        assert_eq!(spare_at(root.path(), ACCOUNT, 1_510_000), MAX_ATTEMPTS - 1);
        // Attempts leave the window after five minutes.
        assert_eq!(
            spare_at(root.path(), ACCOUNT, 1_500_000 + WINDOW_MS),
            MAX_ATTEMPTS
        );
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", 2_000_000).unwrap();
        attempt.finish_at(Outcome::Rejected, 2_001_000).unwrap();
        drop(attempt);
        assert_eq!(
            spare_at(root.path(), ACCOUNT, 3_000_000),
            0,
            "rejected session"
        );
    }
    #[test]
    fn a_background_retry_never_signs_in_after_a_failure() {
        let root = tempfile::tempdir().unwrap();
        assert!(spare_at(root.path(), ACCOUNT, 1_000_000) > 2);
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", 1_000_000).unwrap();
        attempt.finish_at(Outcome::Temporary, 1_001_000).unwrap();
        drop(attempt);
        assert!(!background_may_sign_in(root.path(), ACCOUNT));
    }
    #[test]
    fn only_the_short_gap_after_a_sign_in_is_waited_out() {
        let root = tempfile::tempdir().unwrap();
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", 100_000).unwrap();
        attempt.finish_at(Outcome::Success, 101_000).unwrap();
        drop(attempt);
        let soon = Attempt::begin_at(root.path(), ACCOUNT, "token", 101_500)
            .err()
            .unwrap();
        assert_eq!(
            short_cooldown(&soon),
            Some(std::time::Duration::from_secs(3))
        );
        assert!(Attempt::begin_at(root.path(), ACCOUNT, "token", 104_000).is_ok());
        // A failure's backoff and a sign-in in flight are never waited out.
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", 400_000).unwrap();
        let in_flight = Attempt::begin_at(root.path(), ACCOUNT, "token", 400_500)
            .err()
            .unwrap();
        assert_eq!(short_cooldown(&in_flight), None);
        attempt.finish_at(Outcome::Temporary, 401_000).unwrap();
        drop(attempt);
        let backoff = Attempt::begin_at(root.path(), ACCOUNT, "token", 402_000)
            .err()
            .unwrap();
        assert_eq!(short_cooldown(&backoff), None);
    }
    #[test]
    fn a_warm_up_sign_in_that_is_cut_off_or_fails_leaves_only_the_short_gap() {
        let root = tempfile::tempdir().unwrap();
        let clock = now().unwrap();
        // Cut off after its login was sent: dropped without an outcome.
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", clock)
            .unwrap()
            .of_warmup();
        attempt.mark_sent();
        drop(attempt);
        let state = |root: &Path| -> State {
            serde_json::from_slice(
                &fs::read(root.join(format!("core-auth-budget/{ACCOUNT}.json"))).unwrap(),
            )
            .unwrap()
        };
        let row = state(root.path());
        assert!(
            row.next_allowed <= now().unwrap() + SHORT_COOLDOWN_MS,
            "the in-flight cooldown stayed"
        );
        assert_eq!((row.failures, row.attempts), (0, 1));
        // Failed for a passing reason: no backoff and no failure for the launch to inherit.
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", clock + 10_000)
            .unwrap()
            .of_warmup();
        attempt
            .finish_at(Outcome::Abandoned, clock + 40_000)
            .unwrap();
        attempt.dropped = None;
        drop(attempt);
        let row = state(root.path());
        assert_eq!(
            (row.next_allowed, row.failures, row.attempts),
            (clock + 40_000 + SHORT_COOLDOWN_MS, 0, 2)
        );
        // A launch's attempt keeps its conservative cooldown when it is dropped.
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", clock + 50_000).unwrap();
        attempt.mark_sent();
        drop(attempt);
        assert_eq!(state(root.path()).next_allowed, clock + 50_000 + 120_000);
    }
    #[test]
    fn a_start_cancelled_before_its_login_costs_no_cooldown() {
        let root = tempfile::tempdir().unwrap();
        let row = |root: &Path| -> State {
            serde_json::from_slice(
                &fs::read(root.join(format!("core-auth-budget/{ACCOUNT}.json"))).unwrap(),
            )
            .unwrap()
        };
        // Cancelled while Steam was starting: the attempt is dropped before any login.
        for warmup in [false, true] {
            let attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", 100_000).unwrap();
            let attempt = if warmup { attempt.of_warmup() } else { attempt };
            assert!(!attempt.sent());
            drop(attempt);
            let state = row(root.path());
            assert_eq!(
                (state.next_allowed, state.failures, state.attempts),
                (0, 0, 0)
            );
        }
        assert!(Attempt::begin_at(root.path(), ACCOUNT, "token", 102_000).is_ok());
        // Cancelled after the login was sent: the in-flight cooldown stays.
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "token", 200_000).unwrap();
        attempt.mark_sent();
        assert!(attempt.sent());
        drop(attempt);
        assert_eq!(row(root.path()).next_allowed, 200_000 + 120_000);
        assert!(Attempt::begin_at(root.path(), ACCOUNT, "token", 249_000).is_err());
    }
    #[test]
    fn early_error_unlocks_while_an_inherited_descriptor_stays_open() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("budget.lock");
        let open = || {
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&path)
                .unwrap()
        };
        let mut inherited = None;
        let refused = (|| -> Result<()> {
            let lock = BudgetLock::acquire(open())?;
            // dup and fork retain the same open file description and flock.
            inherited = Some(lock.0.try_clone()?);
            anyhow::bail!("saved session rejected before Attempt construction")
        })();
        assert!(refused.is_err());
        assert!(inherited.is_some());
        let retry = BudgetLock::acquire(open());
        assert!(retry.is_ok(), "early error retained the inherited lock");
        drop(retry);
        drop(inherited);
    }
    #[test]
    fn a_new_process_cannot_reset_failure_backoff() {
        let root = tempfile::tempdir().unwrap();
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "fixture", 100_000).unwrap();
        attempt.finish_at(Outcome::RateLimited, 100_001).unwrap();
        drop(attempt);
        assert!(
            Attempt::begin_at(root.path(), ACCOUNT, "fixture", 130_000)
                .err()
                .unwrap()
                .to_string()
                .contains("cooling down")
        );
        assert!(Attempt::begin_at(root.path(), ACCOUNT, "fixture", 160_001).is_ok());
    }
    #[test]
    fn dropped_inflight_attempt_retains_cooldown_and_concurrent_calls_are_coalesced() {
        let root = tempfile::tempdir().unwrap();
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "fixture", 100_000).unwrap();
        attempt.mark_sent();
        let busy = Attempt::begin_at(root.path(), ACCOUNT, "fixture", 150_000)
            .err()
            .unwrap();
        assert!(busy.is::<SignInProgress>());
        assert!(!busy.to_string().contains("seconds"));
        drop(attempt);
        assert!(Attempt::begin_at(root.path(), ACCOUNT, "fixture", 110_000).is_err());
        assert!(Attempt::begin_at(root.path(), ACCOUNT, "fixture", 220_000).is_ok());
    }
    #[test]
    fn credential_rejection_requires_a_changed_saved_session() {
        let root = tempfile::tempdir().unwrap();
        let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "old-token", 100_000).unwrap();
        attempt.finish_at(Outcome::Rejected, 100_001).unwrap();
        drop(attempt);
        assert!(
            Attempt::begin_at(root.path(), ACCOUNT, "old-token", 900_000)
                .err()
                .unwrap()
                .to_string()
                .contains("Sign out")
        );
        assert!(Attempt::begin_at(root.path(), ACCOUNT, "new-token", 900_000).is_ok());
        let bytes =
            fs::read_to_string(root.path().join(format!("core-auth-budget/{ACCOUNT}.json")))
                .unwrap();
        assert!(!bytes.contains("old-token") && !bytes.contains("new-token"));
    }
    #[test]
    fn successful_fast_plays_remain_bounded() {
        let root = tempfile::tempdir().unwrap();
        for n in 0..MAX_ATTEMPTS {
            let clock = 100_000 + n as u64 * 4_000;
            let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "fixture", clock).unwrap();
            attempt.finish_at(Outcome::Success, clock).unwrap();
        }
        assert!(Attempt::begin_at(root.path(), ACCOUNT, "fixture", 129_000).is_err());
    }
    #[test]
    fn a_window_boundary_cannot_create_two_bursts() {
        let root = tempfile::tempdir().unwrap();
        for n in 0..MAX_ATTEMPTS {
            let clock = 278_000 + n as u64 * 4_000;
            let mut attempt = Attempt::begin_at(root.path(), ACCOUNT, "fixture", clock).unwrap();
            attempt.finish_at(Outcome::Success, clock).unwrap();
        }
        assert!(Attempt::begin_at(root.path(), ACCOUNT, "fixture", 302_000).is_err());
    }
    #[test]
    fn a_click_reports_the_longer_cap_deadline_instead_of_only_success_cooldown() {
        let root = tempfile::tempdir().unwrap();
        for n in 0..MAX_ATTEMPTS {
            let clock = 100_000 + n as u64 * 4_000;
            let mut attempt =
                Attempt::begin_at(root.path(), ACCOUNT, "RETRY_CANARY", clock).unwrap();
            attempt.finish_at(Outcome::Success, clock).unwrap();
        }
        let error = Attempt::begin_at(root.path(), ACCOUNT, "RETRY_CANARY", 122_001)
            .err()
            .unwrap();
        assert!(error.to_string().contains("278 seconds"), "{error}");
        assert!(!error.to_string().contains("RETRY_CANARY"));
    }
    #[test]
    fn retry_metadata_is_exact_bounded_and_legacy_normalization_is_durable() {
        assert_eq!(RetryAfter::for_wait(1).seconds, Some(1));
        assert_eq!(RetryAfter::for_wait(3_600_000).seconds, Some(3600));
        assert_eq!(RetryAfter::for_wait(3_600_001).seconds, None);
        let root = tempfile::tempdir().unwrap();
        let mut first =
            Attempt::begin_at(root.path(), ACCOUNT, "PRIVATE_RETRY_CANARY", 100_000).unwrap();
        first.finish_at(Outcome::Success, 100_000).unwrap();
        drop(first);
        let path = root.path().join(format!("core-auth-budget/{ACCOUNT}.json"));
        let mut state: State = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        state.attempt_times.clear();
        state.attempts = 6;
        state.next_allowed = 0;
        fs::write(&path, serde_json::to_vec(&state).unwrap()).unwrap();
        for (clock, expected) in [(100_000, 300), (101_000, 299)] {
            let error = Attempt::begin_at(root.path(), ACCOUNT, "PRIVATE_RETRY_CANARY", clock)
                .err()
                .unwrap();
            assert_eq!(
                error.downcast_ref::<RetryAfter>().unwrap().seconds,
                Some(expected)
            );
            assert!(!error.to_string().contains("PRIVATE_RETRY_CANARY"));
        }
        assert!(Attempt::begin_at(root.path(), ACCOUNT, "PRIVATE_RETRY_CANARY", 400_000).is_ok());
    }
}
