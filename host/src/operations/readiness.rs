//! Readiness ahead of time: the host asks a store to get a game ready before its
//! launch (`Store::get_ready`), so the launch waits less for the store's sign-in.
//!
//! Rules, the same for every store:
//! - one warm-up at a time, and none while a game runs or starts on this host;
//! - a game page asks for its game (`asked`): the newest game wins, a running warm-up of
//!   another game is stopped and the new one starts when it has ended;
//! - a page's game is prepared once the page has been open for `PAGE_SETTLE`, so browsing
//!   through pages prepares nothing;
//! - an idle host prepares installed games that still have one-time work pending
//!   (`idle_due`, `idle_start`), one game and then nothing for five minutes, and never
//!   within five minutes of a page's game: what a store got ready for that page stays for
//!   its launch;
//! - a game the store could not prepare now (stopped, `busy`, a temporary failure) or that
//!   has nothing pending now is looked at again later, each time after a longer wait; a
//!   game that was prepared or failed for good is left alone for this run;
//! - the last played game that a store can prepare is kept ready while the host is idle
//!   (`keep_start`), whatever was played after it: from the
//!   moment its store's account is ready, asked again before a store lets it go;
//! - a launch stops whatever runs here (`host_busy`);
//! - a failure is logged once per store and code, never shown.
//!
//! The clock and the busy fact are passed in, so the rules are tested without a host.
use mygs_store_contract::{ErrorCategory, StopSignal, StoreError, StoreResult, codes};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The idle host prepares nothing for this long after a background warm-up ended. A
/// store counts sign-ins over five minutes: one window then holds one background game's
/// at most, and the rest stay for the owner's launches.
pub const BACKGROUND_EVERY: Duration = Duration::from_secs(300);
/// The same while the game played last is ready: a store holds one game ready at a time, so
/// each background warm-up takes that game's place and costs its sign-in again.
pub const BACKGROUND_BESIDE_KEPT: Duration = Duration::from_secs(3600);
/// How long a store keeps what it got ready for a page's game. Nothing is prepared in the
/// background meanwhile: a store may hold one game ready at a time.
pub const PAGE_FIRST: Duration = Duration::from_secs(300);
/// How long a page is open before its game is prepared. Going from page to page would
/// otherwise stop and start a store's session for each one.
pub const PAGE_SETTLE: Duration = Duration::from_secs(2);
/// After the client said that the page was left: how long until the game played last may take
/// its place. The next page of someone who browses is open by then.
pub const AFTER_PAGE: Duration = Duration::from_secs(20);
/// How often the game played last is asked for again. With the host's look once a minute it
/// stays under the five minutes a store keeps what it got ready, so a session that is still
/// there is reused, not signed in again.
pub const KEEP_EVERY: Duration = Duration::from_secs(180);
/// The first wait before a game that could not be prepared is looked at again. It doubles
/// with every try, up to `RETRY_MAX`.
pub const RETRY_FIRST: Duration = Duration::from_secs(300);
pub const RETRY_MAX: Duration = Duration::from_secs(3600);
/// How often a running warm-up looks for a launch.
const WATCH: Duration = Duration::from_millis(500);
/// The same while a warm-up still waits for its page to settle.
const SETTLE_WATCH: Duration = Duration::from_millis(250);

/// The result of a warm-up that was stopped.
pub fn stopped() -> StoreResult<()> {
    Err(StoreError::new(
        ErrorCategory::Cancelled,
        codes::CANCELLED,
        "Stopped",
    ))
}

#[derive(Default)]
pub struct Stop {
    stopped: AtomicBool,
    /// The store was asked: before that a stop cost nothing.
    begun: AtomicBool,
}
impl Stop {
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
    fn begin(&self) {
        self.begun.store(true, Ordering::SeqCst);
    }
    fn begun(&self) -> bool {
        self.begun.load(Ordering::SeqCst)
    }
}
impl StopSignal for Stop {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

/// One warm-up to run now: `Store::get_ready(Some(game), stop)` of `store`.
#[derive(Clone)]
pub struct Start {
    pub store: String,
    pub game: String,
    pub stop: Arc<Stop>,
    /// The store is asked no sooner.
    not_before: Option<Instant>,
    asked_by: AskedBy,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AskedBy {
    /// A game page.
    Page,
    /// The idle host, for one-time work that is pending.
    Idle,
    /// The idle host, for the game played last.
    Keep,
}

/// What the idle host knows about a game it looked at.
struct Seen {
    /// Not before this time; `None`: not again in this run.
    again: Option<Instant>,
    tries: u32,
}

#[derive(Default)]
struct State {
    running: Option<Start>,
    /// The newest game asked for while another warm-up still ends, and when it may start.
    wanted: Option<(String, String, Instant)>,
    /// Games the idle host has looked at in this run.
    seen: HashMap<(String, String), Seen>,
    last_background: Option<Instant>,
    /// When a page last asked for a game, or its warm-up ended.
    page: Option<Instant>,
    /// The game that page asked for.
    page_game: Option<(String, String)>,
    /// When the client said that this page was left.
    page_left: Option<Instant>,
    /// When the game played last was asked for; `None`: due at the next look.
    kept: Option<Instant>,
    /// A page's game was prepared since: a store holds one game ready, so the game played last
    /// is due once that page is over.
    kept_lost: bool,
    /// What was logged last about the game played last: only a change is said again.
    kept_line: String,
    logged: HashSet<(String, String)>,
    /// Stores whose account session was ready at the last check.
    accounts: HashSet<String>,
}

#[derive(Default)]
pub struct Readiness(Mutex<State>);

impl Readiness {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn start(state: &mut State, store: &str, game: &str, asked_by: AskedBy) -> Start {
        let start = Start {
            store: store.into(),
            game: game.into(),
            stop: Arc::default(),
            not_before: None,
            asked_by,
        };
        state.running = Some(start.clone());
        start
    }

    fn page_start(state: &mut State, store: &str, game: &str, not_before: Instant) -> Start {
        let start = Start {
            not_before: Some(not_before),
            ..Self::start(state, store, game, AskedBy::Page)
        };
        state.running = Some(start.clone());
        start
    }

    /// A client opened this game's page. Returns the warm-up to run now, if any; never waits.
    pub fn asked(&self, store: &str, game: &str, now: Instant, busy: bool) -> Option<Start> {
        let mut state = self.state();
        state.page = Some(now);
        state.page_game = Some((store.into(), game.into()));
        state.page_left = None;
        let settled = now + PAGE_SETTLE;
        if busy {
            return None;
        }
        match &state.running {
            Some(running) if running.store == store && running.game == game => {
                // Stopped already (a newer page, or a launch that did not start): this
                // game is wanted again and starts once the stopped warm-up has ended.
                let again = running.stop.stopped();
                state.wanted = again.then(|| (store.into(), game.into(), settled));
                None
            }
            Some(running) => {
                running.stop.stop();
                state.wanted = Some((store.into(), game.into(), settled));
                None
            }
            None => Some(Self::page_start(&mut state, store, game, settled)),
        }
    }

    /// The client left this game's page. A warm-up that has not asked the store yet ends; one
    /// that has goes on, since its sign-in is spent. `false` when another page is open.
    pub fn left(&self, store: &str, game: &str, now: Instant) -> bool {
        let mut state = self.state();
        let this = |other: &(String, String)| (other.0.as_str(), other.1.as_str()) == (store, game);
        if !state.page_game.as_ref().is_some_and(this) {
            return false;
        }
        state.page_left = Some(now);
        state.wanted = None;
        if let Some(running) = &state.running
            && running.asked_by == AskedBy::Page
            && !running.stop.begun()
        {
            running.stop.stop();
        }
        true
    }

    /// A game runs or starts: whatever runs here stops and nothing waits to start.
    pub fn host_busy(&self) {
        let mut state = self.state();
        state.wanted = None;
        if let Some(running) = &state.running {
            running.stop.stop();
        }
    }

    fn idle(state: &State, now: Instant, busy: bool) -> bool {
        let every = if state.kept.is_some() {
            BACKGROUND_BESIDE_KEPT
        } else {
            BACKGROUND_EVERY
        };
        !busy
            && state.running.is_none()
            && state.wanted.is_none()
            && state
                .last_background
                .is_none_or(|last| now.saturating_duration_since(last) >= every)
            && state
                .page
                .is_none_or(|page| now.saturating_duration_since(page) >= PAGE_FIRST)
    }

    /// The idle host's turn: the games it leaves alone now, when a background warm-up may
    /// start now. The caller then finds an installed game with pending one-time work that
    /// is not among them and hands it to `idle_start`.
    pub fn idle_due(&self, now: Instant, busy: bool) -> Option<HashSet<(String, String)>> {
        let state = self.state();
        Self::idle(&state, now, busy).then(|| {
            state
                .seen
                .iter()
                .filter(|(_, seen)| seen.again.is_none_or(|again| now < again))
                .map(|(game, _)| game.clone())
                .collect()
        })
    }

    /// Starts the background warm-up of the game found, unless the host stopped being idle.
    pub fn idle_start(&self, now: Instant, busy: bool, store: &str, game: &str) -> Option<Start> {
        let mut state = self.state();
        if !Self::idle(&state, now, busy) {
            return None;
        }
        Some(Self::start(&mut state, store, game, AskedBy::Idle))
    }

    /// Whether the game played last is due to be asked for. A look before the store reads that
    /// find the game; `keep_start` decides.
    pub fn keep_due(&self, now: Instant, busy: bool) -> bool {
        Self::keep_may_run(&self.state(), now, busy)
    }

    fn keep_may_run(state: &State, now: Instant, busy: bool) -> bool {
        !busy
            && state.running.is_none()
            && state.wanted.is_none()
            && (state.kept_lost
                || state
                    .kept
                    .is_none_or(|kept| now.saturating_duration_since(kept) >= KEEP_EVERY))
    }

    /// Keeps the game played last ready: the warm-up to run now, if it is due. What a store
    /// got ready for another game's page stays for that page's launch.
    pub fn keep_start(&self, now: Instant, busy: bool, store: &str, game: &str) -> Option<Start> {
        let mut state = self.state();
        let within =
            |at: Option<Instant>, d| at.is_some_and(|at| now.saturating_duration_since(at) < d);
        let page_open = match state.page_left {
            Some(_) => within(state.page_left, AFTER_PAGE),
            None => within(state.page, PAGE_FIRST),
        };
        let other_page = page_open
            && state
                .page_game
                .as_ref()
                .is_none_or(|page| (page.0.as_str(), page.1.as_str()) != (store, game));
        if other_page || !Self::keep_may_run(&state, now, busy) {
            return None;
        }
        state.kept = Some(now);
        state.kept_lost = false;
        Some(Self::start(&mut state, store, game, AskedBy::Keep))
    }

    fn later(state: &mut State, game: (String, String), now: Instant) {
        let seen = state.seen.entry(game).or_insert(Seen {
            again: Some(now),
            tries: 0,
        });
        if seen.again.is_some() {
            let wait = RETRY_FIRST
                .saturating_mul(1 << seen.tries.min(4))
                .min(RETRY_MAX);
            seen.again = Some(now + wait);
            seen.tries += 1;
        }
    }

    /// The account loop's answer for a store (`get_ready(None)`).
    pub fn account(&self, store: &str, ready: bool) {
        let mut state = self.state();
        if ready {
            state.accounts.insert(store.into());
        } else {
            state.accounts.remove(store);
        }
    }

    /// Whether the store's account session was ready at the last check. Nothing is
    /// prepared for a store that is signed out or not connected.
    pub fn account_ready(&self, store: &str) -> bool {
        self.state().accounts.contains(store)
    }

    /// The idle host looked at this game and found nothing to prepare now. That can
    /// change (its route, its installation), so the game is looked at again later.
    pub fn nothing_pending(&self, store: &str, game: &str, now: Instant) {
        Self::later(&mut self.state(), (store.into(), game.into()), now);
    }

    /// A warm-up ended. Returns the line to log (a failure seen for the first time) and
    /// the warm-up to run next (the newest game asked for meanwhile).
    pub fn finished(
        &self,
        result: &StoreResult<()>,
        now: Instant,
        busy: bool,
    ) -> (Option<String>, Option<Start>) {
        let mut state = self.state();
        let Some(ended) = state.running.take() else {
            return (None, None);
        };
        match ended.asked_by {
            AskedBy::Page => {
                state.page = Some(now);
                state.kept_lost |= ended.stop.begun();
            }
            AskedBy::Idle => {
                state.last_background = Some(now);
                // It took the place of the game played last, which is due again.
                state.kept = None;
            }
            // The first background warm-up waits its hour from here.
            AskedBy::Keep if result.is_ok() => {
                state.last_background.get_or_insert(now);
            }
            AskedBy::Keep => {}
        }
        let game = (ended.store.clone(), ended.game.clone());
        // Stopped, in use or a passing failure: the store could not prepare it now.
        let not_now = result.as_ref().is_err_and(|error| {
            matches!(
                error.category,
                ErrorCategory::Cancelled | ErrorCategory::Temporary | ErrorCategory::Conflict
            )
        });
        if ended.asked_by == AskedBy::Keep {
            // The store could not now (it saves its sign-ins for a launch, for example): asked
            // again at the next look, not minutes later. The idle host's list is not concerned.
            if not_now {
                state.kept = None;
            }
        } else if ended.asked_by == AskedBy::Page && !ended.stop.begun() && not_now {
            // Its page was left before the store was asked: nothing is known about the game.
        } else if not_now {
            Self::later(&mut state, game, now);
        } else {
            state.seen.insert(
                game,
                Seen {
                    again: None,
                    tries: 0,
                },
            );
        }
        let failed = match result {
            // A stop and a store in use are no failures.
            Err(error)
                if error.category != ErrorCategory::Cancelled
                    && error.code != codes::BUSY
                    && state
                        .logged
                        .insert((ended.store.clone(), error.code.clone())) =>
            {
                Some(format!(
                    "readiness store={} not ready: {} {}",
                    ended.store,
                    error.code,
                    mygs_library::log::redact(if error.detail.is_empty() {
                        &error.message
                    } else {
                        &error.detail
                    })
                ))
            }
            _ => None,
        };
        let line = failed.or_else(|| said(&mut state, &ended, result));
        let next = state
            .wanted
            .take()
            .filter(|_| !busy)
            .map(|(store, game, settled)| Self::page_start(&mut state, &store, &game, settled));
        (line, next)
    }
}

/// The log line of a warm-up for a page's game or the game played last: whether it is ready, or
/// why the store could not now. A stop is never said and a failure has its own line. The game
/// played last is asked for every few minutes, so only a change is said.
fn said(state: &mut State, ended: &Start, result: &StoreResult<()>) -> Option<String> {
    let asked_by = match ended.asked_by {
        AskedBy::Idle => return None,
        AskedBy::Page => "page",
        AskedBy::Keep => "last-played",
    };
    let outcome = match result {
        Ok(()) => "ready".to_owned(),
        Err(error) if error.code != codes::BUSY => return None,
        Err(error) => format!(
            "not ready: {} {}",
            error.code,
            mygs_library::log::redact(&error.detail)
        ),
    };
    let line = format!(
        "readiness store={} game={} for={asked_by} {}",
        ended.store,
        ended.game,
        outcome.trim_end()
    );
    if ended.asked_by == AskedBy::Keep {
        if state.kept_line == line {
            return None;
        }
        state.kept_line.clone_from(&line);
    }
    Some(line)
}

/// Waits until `start` may ask its store. `false`: it was stopped, or a game runs or starts.
async fn settled<B, F>(readiness: &Readiness, start: &Start, busy: &B) -> bool
where
    B: Fn() -> F,
    F: Future<Output = bool>,
{
    loop {
        if start.not_before.is_some_and(|at| at > Instant::now()) && busy().await {
            readiness.host_busy();
        }
        if start.stop.stopped() {
            return false;
        }
        let wait = start.not_before.map_or(Duration::ZERO, |at| {
            at.saturating_duration_since(Instant::now())
        });
        if wait.is_zero() {
            start.stop.begin();
            return true;
        }
        tokio::time::sleep(wait.min(SETTLE_WATCH)).await;
    }
}

/// Runs `first` and every warm-up that follows it, one at a time. `call` is the store's
/// `get_ready` (blocking); `busy` says whether a game runs or starts on this host.
pub async fn run<C, B, F>(readiness: Arc<Readiness>, first: Start, call: C, busy: B)
where
    C: Fn(&str, &str, &dyn StopSignal) -> StoreResult<()> + Send + Sync + 'static,
    B: Fn() -> F,
    F: Future<Output = bool>,
{
    let call = Arc::new(call);
    let mut next = Some(first);
    while let Some(start) = next {
        if !settled(&readiness, &start, &busy).await {
            next = readiness
                .finished(&stopped(), Instant::now(), busy().await)
                .1;
            continue;
        }
        let work = tokio::task::spawn_blocking({
            let (call, start) = (call.clone(), start.clone());
            move || call(&start.store, &start.game, start.stop.as_ref())
        });
        tokio::pin!(work);
        let result = loop {
            tokio::select! {
                result=&mut work=>break result,
                _=tokio::time::sleep(WATCH)=>{
                    if busy().await {
                        readiness.host_busy();
                    }
                }
            }
        };
        // A panicked store call ends this warm-up like a stopped one.
        let result = result.unwrap_or_else(|_| stopped());
        let (line, following) = readiness.finished(&result, Instant::now(), busy().await);
        if let Some(line) = line {
            mygs_library::log::line("stores", &line);
        }
        next = following;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ended(readiness: &Readiness, now: Instant) -> (Option<String>, Option<Start>) {
        readiness.finished(&Ok(()), now, false)
    }

    fn busy_store() -> StoreResult<()> {
        Err(StoreError::new(
            ErrorCategory::Conflict,
            codes::BUSY,
            "Store is in use",
        ))
    }

    /// The host's idle turn with a fixed list of games that have work pending.
    fn idle_tick(
        readiness: &Readiness,
        now: Instant,
        busy: bool,
        pending: &[(&str, &str)],
    ) -> Option<Start> {
        let seen = readiness.idle_due(now, busy)?;
        let (store, game) = pending
            .iter()
            .find(|(store, game)| !seen.contains(&(store.to_string(), game.to_string())))?;
        readiness.idle_start(now, busy, store, game)
    }

    #[test]
    fn one_warm_up_at_a_time_and_the_newest_game_wins() {
        let readiness = Readiness::default();
        let now = Instant::now();
        let first = readiness.asked("steam", "620", now, false).expect("starts");
        assert!(!first.stop.stopped());
        // The same game again changes nothing.
        assert!(readiness.asked("steam", "620", now, false).is_none());
        assert!(!first.stop.stopped());
        // Two other games while the first still runs: it is stopped, only the newest waits.
        assert!(readiness.asked("steam", "400", now, false).is_none());
        assert!(first.stop.stopped());
        assert!(readiness.asked("epic", "fortnite", now, false).is_none());
        let (_, next) = ended(&readiness, now);
        let next = next.expect("the newest game starts");
        assert_eq!(
            (next.store.as_str(), next.game.as_str()),
            ("epic", "fortnite")
        );
        assert!(!next.stop.stopped());
        assert!(ended(&readiness, now).1.is_none());
    }

    #[test]
    fn the_game_played_last_is_kept_ready_and_leaves_a_page_its_own_game() {
        let readiness = Readiness::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let keep = |now, busy| readiness.keep_start(now, busy, "steam", "620");
        assert!(keep(at(0), true).is_none(), "never while a game runs");
        assert_eq!(keep(at(0), false).unwrap().game, "620");
        assert!(keep(at(0), false).is_none(), "one at a time");
        // In use now: it is asked for again at the next look, and that is logged once.
        let (line, next) = readiness.finished(&busy_store(), at(5), false);
        assert!(next.is_none());
        assert_eq!(
            line.as_deref(),
            Some("readiness store=steam game=620 for=last-played not ready: busy")
        );
        assert!(keep(at(60), false).is_some());
        assert_eq!(readiness.finished(&busy_store(), at(61), false).0, None);
        assert!(keep(at(120), false).is_some());
        assert_eq!(
            ended(&readiness, at(125)).0.as_deref(),
            Some("readiness store=steam game=620 for=last-played ready")
        );
        assert!(keep(at(299), false).is_none());
        assert!(keep(at(300), false).is_some());
        assert_eq!(
            ended(&readiness, at(301)).0,
            None,
            "still ready: nothing new"
        );
        // Another game's page keeps what was got ready for it for five minutes.
        assert!(readiness.asked("steam", "70", at(400), false).is_some());
        ended(&readiness, at(401));
        assert!(keep(at(700), false).is_none());
        assert!(keep(at(701), false).is_some());
        ended(&readiness, at(702));
        // Its own page is no reason to let it go.
        assert!(readiness.asked("steam", "620", at(800), false).is_some());
        ended(&readiness, at(801));
        assert!(keep(at(881), false).is_some());
        // A page opened meanwhile still wins.
        assert!(readiness.asked("steam", "70", at(882), false).is_none());
        assert_eq!(ended(&readiness, at(883)).1.unwrap().game, "70");
    }

    #[test]
    fn the_game_played_last_comes_back_soon_after_the_pages_are_left() {
        let readiness = Readiness::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let keep = |now| readiness.keep_start(now, false, "steam", "620");
        let visit = |game: &str, now, prepared: bool| {
            let page = readiness.asked("steam", game, now, false).unwrap();
            if prepared {
                page.stop.begin();
            }
            readiness.finished(&if prepared { Ok(()) } else { stopped() }, now, false);
        };
        assert!(keep(at(0)).is_some());
        ended(&readiness, at(1));
        // A page that was only passed over took nothing from the game played last.
        visit("70", at(10), false);
        assert!(readiness.left("steam", "70", at(11)));
        assert!(!readiness.keep_due(at(100), false));
        // One that was prepared did: it is due once the page has been left for a while.
        visit("70", at(110), true);
        assert!(keep(at(150)).is_none(), "its page is still open");
        assert!(readiness.left("steam", "70", at(160)));
        assert!(keep(at(179)).is_none(), "the next page may follow");
        // It did follow: the wait starts again there.
        visit("80", at(179), true);
        assert!(!readiness.left("steam", "70", at(180)), "not the open page");
        assert!(keep(at(185)).is_none());
        assert!(readiness.left("steam", "80", at(190)));
        assert!(keep(at(209)).is_none());
        assert!(keep(at(210)).is_some());
        ended(&readiness, at(211));
        assert!(!readiness.keep_due(at(212), false), "and only once");
        // Also when it was got ready a moment before the page took its place.
        visit("70", at(215), true);
        assert!(readiness.left("steam", "70", at(216)));
        assert!(keep(at(236)).is_some());
        ended(&readiness, at(237));
        // The games with work pending still leave a prepared page its five minutes.
        assert!(readiness.idle_due(at(300), false).is_none());
    }

    #[tokio::test]
    async fn a_page_prepares_its_game_only_once_it_has_been_open_for_a_moment() {
        let calls = Arc::new(Mutex::new(vec![]));
        let readiness = Arc::new(Readiness::default());
        let busy = Arc::new(AtomicBool::new(false));
        let runner = |first| {
            let (calls, busy) = (calls.clone(), busy.clone());
            tokio::spawn(run(
                readiness.clone(),
                first,
                move |_: &str, game: &str, _: &dyn StopSignal| {
                    calls.lock().unwrap().push(game.to_owned());
                    Ok(())
                },
                move || {
                    let busy = busy.clone();
                    async move { busy.load(Ordering::SeqCst) }
                },
            ))
        };
        let called = || calls.lock().unwrap().clone();
        // Three pages in quick succession, then the last one is left as well: no store is asked.
        let work = runner(
            readiness
                .asked("steam", "1", Instant::now(), false)
                .unwrap(),
        );
        for game in ["2", "3"] {
            tokio::task::yield_now().await;
            assert!(
                readiness
                    .asked("steam", game, Instant::now(), false)
                    .is_none()
            );
        }
        assert!(readiness.left("steam", "3", Instant::now()));
        work.await.unwrap();
        assert!(called().is_empty(), "{:?}", called());
        // One page, left before it settled.
        let only = readiness
            .asked("steam", "6", Instant::now(), false)
            .unwrap();
        assert!(readiness.left("steam", "6", Instant::now()));
        assert!(only.stop.stopped());
        runner(only).await.unwrap();
        assert!(called().is_empty(), "{:?}", called());
        // A launch while a page settles: the store is not asked either.
        busy.store(true, Ordering::SeqCst);
        runner(
            readiness
                .asked("steam", "4", Instant::now(), false)
                .unwrap(),
        )
        .await
        .unwrap();
        assert!(called().is_empty(), "{:?}", called());
        busy.store(false, Ordering::SeqCst);
        // A page that stays: its game is prepared, and not before the wait is over.
        let opened = Instant::now();
        runner(readiness.asked("steam", "5", opened, false).unwrap())
            .await
            .unwrap();
        assert_eq!(called(), ["5"]);
        // Once the store was asked, leaving the page wastes no sign-in.
        let begun = readiness.asked("steam", "5", opened, false).unwrap();
        begun.stop.begin();
        assert!(readiness.left("steam", "5", Instant::now()));
        assert!(!begun.stop.stopped());
        ended(&readiness, Instant::now());
        assert!(opened.elapsed() >= PAGE_SETTLE);
        // A page that was stopped before the store was asked says nothing about its game.
        let skipped = readiness
            .idle_due(Instant::now() + PAGE_FIRST + BACKGROUND_BESIDE_KEPT, false)
            .unwrap();
        assert_eq!(skipped.len(), 1, "{skipped:?}");
    }

    #[test]
    fn background_work_leaves_the_game_played_last_its_place_for_an_hour() {
        let readiness = Readiness::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let keep = |now| readiness.keep_start(now, false, "steam", "620");
        let idle = |now| idle_tick(&readiness, now, false, &[("steam", "440"), ("steam", "70")]);
        assert!(keep(at(0)).is_some());
        ended(&readiness, at(5));
        assert!(idle(at(60)).is_none(), "not right after it");
        assert!(idle(at(3604)).is_none());
        assert_eq!(idle(at(3605)).unwrap().game, "440");
        ended(&readiness, at(3610));
        // The store holds the other game now: this one is due at once.
        assert!(keep(at(3611)).is_some());
        ended(&readiness, at(3612));
        assert!(idle(at(4000)).is_none());
        // A game that cannot be got ready holds nothing up.
        assert!(keep(at(4100)).is_some());
        readiness.finished(&busy_store(), at(4101), false);
        assert_eq!(idle(at(4102)).unwrap().game, "70");
    }

    #[test]
    fn going_back_to_a_page_whose_warm_up_was_stopped_starts_it_again() {
        let readiness = Readiness::default();
        let now = Instant::now();
        let first = readiness.asked("steam", "620", now, false).unwrap();
        assert!(readiness.asked("steam", "400", now, false).is_none());
        // Back on the first page before its stopped warm-up has ended.
        assert!(readiness.asked("steam", "620", now, false).is_none());
        let (_, again) = readiness.finished(&stopped(), now, false);
        let again = again.expect("the page that is open is warmed");
        assert_eq!(again.game, "620");
        assert!(first.stop.stopped() && !again.stop.stopped());
        assert!(ended(&readiness, now).1.is_none());
        // The same after a launch stopped the warm-up and did not start.
        let first = readiness.asked("steam", "620", now, false).unwrap();
        readiness.host_busy();
        assert!(readiness.asked("steam", "620", now, false).is_none());
        let again = readiness.finished(&stopped(), now, false).1.unwrap();
        assert!(first.stop.stopped() && !again.stop.stopped());
    }

    #[test]
    fn nothing_starts_while_a_game_runs_or_starts_and_a_launch_stops_a_warm_up() {
        let readiness = Readiness::default();
        let now = Instant::now();
        assert!(readiness.asked("steam", "620", now, true).is_none());
        let now = now + PAGE_FIRST;
        assert!(readiness.idle_due(now, true).is_none());
        assert!(readiness.idle_start(now, true, "steam", "620").is_none());
        let running = readiness.asked("steam", "620", now, false).unwrap();
        assert!(readiness.asked("steam", "400", now, false).is_none());
        readiness.host_busy();
        assert!(running.stop.stopped());
        // The game that waited does not start behind the launch.
        assert!(readiness.finished(&Ok(()), now, true).1.is_none());
        assert!(ended(&readiness, now).1.is_none());
        // A game asked for during the launch's start is dropped as well.
        let running = readiness.asked("steam", "620", now, false).unwrap();
        assert!(readiness.asked("steam", "400", now, false).is_none());
        assert!(readiness.finished(&Ok(()), now, true).1.is_none());
        assert!(running.stop.stopped());
    }

    #[test]
    fn the_idle_host_prepares_one_game_and_then_nothing_for_five_minutes() {
        let readiness = Readiness::default();
        let games = [("steam", "1"), ("steam", "2")];
        let start = Instant::now();
        let first = idle_tick(&readiness, start, false, &games).unwrap();
        assert_eq!(first.game, "1");
        // Not beside a running warm-up.
        assert!(idle_tick(&readiness, start + BACKGROUND_EVERY, false, &games).is_none());
        // Counted from its end: its last sign-in has left the store's five minutes
        // before the next game signs in.
        let end = start + Duration::from_secs(70);
        ended(&readiness, end);
        assert!(idle_tick(&readiness, start + BACKGROUND_EVERY, false, &games).is_none());
        let soon = end + BACKGROUND_EVERY - Duration::from_secs(1);
        assert!(idle_tick(&readiness, soon, false, &games).is_none());
        let later = end + BACKGROUND_EVERY;
        let second = idle_tick(&readiness, later, false, &games).unwrap();
        assert_eq!(second.game, "2");
        // A warm-up that starts between the look and the start wins.
        assert!(
            readiness
                .idle_start(later + BACKGROUND_EVERY, false, "steam", "3")
                .is_none()
        );
        ended(&readiness, later);
        // A game that was prepared is left alone for the rest of the run.
        assert!(idle_tick(&readiness, later + RETRY_MAX * 2, false, &games).is_none());
    }

    #[test]
    fn a_page_comes_first_and_keeps_what_was_prepared_for_it() {
        let readiness = Readiness::default();
        let games = [("steam", "1")];
        let start = Instant::now();
        // A page's game is being prepared: nothing in the background beside it.
        let asked = readiness.asked("steam", "9", start, false).unwrap();
        assert!(idle_tick(&readiness, start + PAGE_FIRST, false, &games).is_none());
        let done = start + Duration::from_secs(40);
        ended(&readiness, done);
        assert!(!asked.stop.stopped());
        // The store keeps the page's game ready: the idle host does not take it away.
        let soon = done + PAGE_FIRST - Duration::from_secs(1);
        assert!(idle_tick(&readiness, soon, false, &games).is_none());
        // A page opened while a game runs counts as well, though nothing started for it.
        assert!(readiness.asked("steam", "8", soon, true).is_none());
        assert!(idle_tick(&readiness, done + PAGE_FIRST, false, &games).is_none());
        assert_eq!(
            idle_tick(&readiness, soon + PAGE_FIRST, false, &games)
                .unwrap()
                .game,
            "1"
        );
    }

    #[test]
    fn a_game_that_could_not_be_prepared_now_is_tried_again_later_and_later() {
        let readiness = Readiness::default();
        let games = [("steam", "1")];
        let mut now = Instant::now();
        let failed = |category, code: &str| Err(StoreError::new(category, code, "Not now"));
        // In use, stopped by a launch, a passing failure: each time a longer wait.
        for (result, wait) in [
            (busy_store(), RETRY_FIRST),
            (stopped(), RETRY_FIRST * 2),
            (
                failed(ErrorCategory::Temporary, codes::RATE_LIMITED),
                RETRY_FIRST * 4,
            ),
            (busy_store(), RETRY_FIRST * 8),
            (busy_store(), RETRY_MAX),
            (busy_store(), RETRY_MAX),
        ] {
            assert_eq!(idle_tick(&readiness, now, false, &games).unwrap().game, "1");
            readiness.finished(&result, now, false);
            let early = now + wait - Duration::from_secs(1);
            assert!(
                idle_tick(&readiness, early, false, &games).is_none(),
                "{wait:?}"
            );
            now += wait;
        }
        // A failure for good ends it for this run.
        assert!(idle_tick(&readiness, now, false, &games).is_some());
        readiness.finished(
            &failed(ErrorCategory::Internal, codes::STORE_FAILED),
            now,
            false,
        );
        assert!(idle_tick(&readiness, now + RETRY_MAX * 2, false, &games).is_none());
        // A game with nothing pending now is looked at again later too.
        let readiness = Readiness::default();
        let now = Instant::now();
        readiness.nothing_pending("steam", "1", now);
        let skipped = |at| {
            readiness
                .idle_due(at, false)
                .unwrap()
                .contains(&("steam".to_string(), "1".to_string()))
        };
        assert!(skipped(now) && skipped(now + RETRY_FIRST - Duration::from_secs(1)));
        assert!(!skipped(now + RETRY_FIRST));
    }

    #[test]
    fn nothing_is_prepared_for_a_store_whose_account_is_not_ready() {
        let readiness = Readiness::default();
        assert!(!readiness.account_ready("steam"));
        readiness.account("steam", true);
        assert!(readiness.account_ready("steam") && !readiness.account_ready("epic"));
        readiness.account("steam", false);
        assert!(!readiness.account_ready("steam"));
    }

    #[test]
    fn a_failure_is_logged_once_per_store_and_code_and_a_stop_never() {
        let readiness = Readiness::default();
        let failed = |code: &str, category| {
            Err(StoreError::new(category, code, "Steam is not connected")
                .with_detail("token=abcdefghijklmnopqrstuvwxyz0123456789"))
        };
        let mut lines = vec![];
        let now = Instant::now();
        for result in [
            failed(codes::CONNECTION_REQUIRED, ErrorCategory::Temporary),
            failed(codes::CONNECTION_REQUIRED, ErrorCategory::Temporary),
            failed(codes::CANCELLED, ErrorCategory::Cancelled),
            // In use is a normal answer, not a failure.
            failed(codes::BUSY, ErrorCategory::Conflict),
            failed(codes::RATE_LIMITED, ErrorCategory::Temporary),
        ] {
            readiness.asked("steam", "620", now, false).unwrap();
            lines.extend(readiness.finished(&result, now, false).0);
        }
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].contains("store=steam") && lines[0].contains(codes::CONNECTION_REQUIRED));
        // A store in use is no failure, only the reason why the page's game is not ready.
        assert!(lines[1].contains("for=page not ready: busy"));
        assert!(lines[2].contains(codes::RATE_LIMITED));
    }

    /// A store whose warm-up lasts until it is stopped.
    fn until_stopped(
        calls: Arc<Mutex<Vec<String>>>,
    ) -> impl Fn(&str, &str, &dyn StopSignal) -> StoreResult<()> {
        move |_, game, stop| {
            calls.lock().unwrap().push(game.to_owned());
            // The second game ends by itself; the first only when stopped.
            while game == "620" && !stop.stopped() {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_runner_stops_a_warm_up_for_the_newest_game_and_for_a_launch() {
        let calls = Arc::new(Mutex::new(vec![]));
        let readiness = Arc::new(Readiness::default());
        // Pages that have settled already.
        let now = Instant::now() - PAGE_SETTLE;
        let first = readiness.asked("steam", "620", now, false).unwrap();
        let runner = tokio::spawn(run(
            readiness.clone(),
            first,
            until_stopped(calls.clone()),
            || async { false },
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(readiness.asked("steam", "400", now, false).is_none());
        tokio::time::timeout(Duration::from_secs(5), runner)
            .await
            .expect("the first warm-up stopped and the second ran")
            .unwrap();
        assert_eq!(*calls.lock().unwrap(), ["620", "400"]);
        // A launch: the host turns busy while a warm-up runs, and the runner stops it.
        let busy = Arc::new(AtomicBool::new(false));
        let first = readiness.asked("steam", "620", now, false).unwrap();
        let runner = tokio::spawn(run(
            readiness.clone(),
            first.clone(),
            until_stopped(calls.clone()),
            {
                let busy = busy.clone();
                move || {
                    let busy = busy.clone();
                    async move { busy.load(Ordering::SeqCst) }
                }
            },
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!first.stop.stopped());
        busy.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(5), runner)
            .await
            .expect("the launch stopped the warm-up")
            .unwrap();
        assert!(first.stop.stopped());
        assert!(readiness.asked("steam", "620", now, true).is_none());
    }
}
