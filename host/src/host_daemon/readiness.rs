//! The host side of readiness ahead of time: which store call each rule of
//! `operations::readiness` runs, for every registered store alike.
use super::wire::WireReply;
use super::{Shared, blocking, store_ops::with_store, store_registry::StoreRegistry};
use crate::feature::TrustedClient;
use crate::operations::launch_checks;
use crate::operations::readiness::{self, Readiness, Start};
use anyhow::Result;
use mygs_store_contract::{
    ErrorCategory, InstallState, LaunchRequest, StopSignal, Store, StoreError, codes,
};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

/// Games the idle host asks a store about in one turn.
const PROBES: usize = 3;
/// How often the idle host looks whether a background warm-up is due.
const IDLE_LOOK: std::time::Duration = std::time::Duration::from_secs(60);

struct Never;
impl StopSignal for Never {
    fn stopped(&self) -> bool {
        false
    }
}

/// One store's account session, checked and renewed (`Store::get_ready(None)`). The
/// answer also decides whether anything is prepared for that store's games.
pub(super) async fn account_ready(shared: &Arc<Shared>, store: &str) -> Result<()> {
    let result = match shared.stores.store_registry() {
        Ok(stores) => with_store(stores, store.into(), |s| s.get_ready(None, &Never)).await,
        Err(error) => Err(error),
    };
    shared.readiness.account(store, result.is_ok());
    if result.is_ok() {
        // Not a minute later: the first Play after the host's start should not sign in.
        keep_last_played(shared).await;
    }
    result
}

/// Keeps the last played game that a store can get ready so while the host is idle: its Play
/// does not wait for the store's sign-in. `Readiness::keep_start` decides when.
async fn keep_last_played(shared: &Arc<Shared>) {
    let now_busy = busy(shared).await;
    if !shared.readiness.keep_due(Instant::now(), now_busy) {
        return;
    }
    let Some(played) = shared.library.with_play(|play| play.played()).await else {
        return;
    };
    let played: Vec<_> = {
        let library = shared.library.0.lock().await;
        played
            .iter()
            .filter(|game| library.installed(game))
            .filter_map(|game| library.store_game(game))
            .collect()
    };
    let Ok(stores) = shared.stores.store_registry() else {
        return;
    };
    let readiness = shared.readiness.clone();
    let Some((store, id)) = blocking(move || kept_game(&readiness, &stores, played)).await else {
        return;
    };
    // The look took time: a launch or a page that came meanwhile wins.
    let busy = busy(shared).await;
    if let Some(start) = shared
        .readiness
        .keep_start(Instant::now(), busy, &store, &id)
    {
        run(shared, start);
    }
}

/// The game to keep ready, among the games played here (library source and the store's id, the
/// last started first): the first one its store would prepare. A game without a store, of a
/// store that is not ready or with nothing to prepare is passed over. Blocking (store reads).
fn kept_game(
    readiness: &Readiness,
    stores: &StoreRegistry,
    played: Vec<(String, String)>,
) -> Option<(String, String)> {
    played.into_iter().find_map(|(source, game)| {
        let store = stores.by_library_source(&source)?;
        let ready = readiness.account_ready(store.as_str())
            && stores.get(store.as_str()).ok()?.prepares(&game);
        ready.then(|| (store.as_str().to_owned(), game))
    })
}

/// The store of a library game and the game's id there.
async fn store_game(shared: &Arc<Shared>, game: &str) -> Option<(String, String)> {
    let (source, id) = shared.library.0.lock().await.store_game(game)?;
    let store = shared
        .stores
        .store_registry()
        .ok()?
        .by_library_source(&source)?;
    Some((store.as_str().to_owned(), id))
}

async fn busy(shared: &Arc<Shared>) -> bool {
    let shared = shared.clone();
    blocking(move || super::control::host_busy(&shared)).await
}

fn run(shared: &Arc<Shared>, start: Start) {
    let Ok(stores) = shared.stores.store_registry() else {
        shared
            .readiness
            .finished(&readiness::stopped(), Instant::now(), true);
        return;
    };
    let watcher = shared.clone();
    tokio::spawn(readiness::run(
        shared.readiness.clone(),
        start,
        move |store, game, stop| {
            stores
                .get(store)
                .map_err(|_| {
                    StoreError::new(
                        ErrorCategory::Internal,
                        codes::STORE_FAILED,
                        "Store is unavailable",
                    )
                })?
                .get_ready(Some(game), stop)
        },
        move || {
            let shared = watcher.clone();
            async move { busy(&shared).await }
        },
    ));
}

/// The warm-up a page's game gets: only for a store whose account is ready, and never
/// while a game runs or starts.
fn page_start(
    readiness: &Readiness,
    store: &str,
    game: &str,
    now: Instant,
    busy: bool,
) -> Option<Start> {
    readiness
        .account_ready(store)
        .then(|| readiness.asked(store, game, now, busy))
        .flatten()
}

/// A client opened a game's page: the early launch check, cached while the page is
/// open. The store gets a game that could start ready in the background; the answer
/// never waits for that.
pub(super) async fn check_page(shared: &Arc<Shared>, game: &str) -> Value {
    let check = match shared.launch_checks.fresh(game) {
        Some(check) => check,
        None => {
            let check = shared.library.launch_check(game).await;
            shared.launch_checks.store(game, check.clone());
            check
        }
    };
    let reply = launch_checks::reply(&check);
    if reply["ready"] == true && check.blockers.is_empty() {
        page_opened(shared, game.to_owned());
    }
    reply
}

/// The game id of `/mygs/v1/games/<id>/opened`.
pub(super) fn opened(path: &str) -> Option<&str> {
    path.strip_prefix("/mygs/v1/games/")?
        .strip_suffix("/opened")
}

/// `POST /mygs/v1/games/<id>/opened` -> 204 at once: a paired device opened the game's page,
/// which does what `launch.check` does for this host's own app. `DELETE`: it left the page, as
/// `launch.check.discard`. A device that never says so only keeps the game played last waiting
/// for longer.
pub(super) async fn opened_route(
    shared: &Arc<Shared>,
    method: &str,
    game: &str,
    client: Option<&TrustedClient>,
) -> WireReply {
    if client.is_none() {
        return WireReply::error(403, "not-paired");
    }
    if !matches!(method, "POST" | "DELETE") {
        return WireReply::error(405, "method-not-allowed");
    }
    shared.library.ensure_loaded().await;
    if shared.library.0.lock().await.store_game(game).is_none() {
        return WireReply::error(404, "not-found");
    }
    if method == "DELETE" {
        page_left(shared, game).await;
    } else {
        let (shared, game) = (shared.clone(), game.to_owned());
        tokio::spawn(async move { check_page(&shared, &game).await });
    }
    WireReply {
        status: 204,
        content_type: "application/json".into(),
        body: Vec::new(),
        etag: None,
    }
}

/// A game that could start was opened: its store gets it ready in the background. Returns
/// at once.
fn page_opened(shared: &Arc<Shared>, game: String) {
    let shared = shared.clone();
    tokio::spawn(async move {
        let Some((store, id)) = store_game(&shared, &game).await else {
            return;
        };
        let busy = busy(&shared).await;
        if let Some(start) = page_start(&shared.readiness, &store, &id, Instant::now(), busy) {
            run(&shared, start);
        }
    });
}

/// The client left the game's page: its early check is dropped, and the game played last is
/// got ready again once no other page followed (`readiness::AFTER_PAGE`).
pub(super) async fn page_left(shared: &Arc<Shared>, game: &str) {
    shared.launch_checks.discard(game);
    let Some((store, id)) = store_game(shared, game).await else {
        return;
    };
    if shared.readiness.left(&store, &id, Instant::now()) {
        let shared = shared.clone();
        tokio::spawn(async move {
            tokio::time::sleep(readiness::AFTER_PAGE).await;
            keep_last_played(&shared).await;
        });
    }
}

/// An installed game of `store` whose next launch still has one-time work pending, among
/// the first few the idle host does not leave alone now (`skip`). Local reads only
/// (`library`, `route_facts`, `readiness`).
fn pending_game(
    store: &dyn Store,
    id: &str,
    skip: &HashSet<(String, String)>,
    readiness: &Readiness,
    now: Instant,
) -> Option<String> {
    let looked_at = store
        .library()
        .ok()?
        .into_iter()
        .filter(|game| game.install == InstallState::Installed)
        .filter(|game| !skip.contains(&(id.to_owned(), game.id.clone())))
        .take(PROBES);
    for game in looked_at {
        let pending = store
            .route_facts(&game.id, &[])
            .ok()
            .and_then(|facts| facts.preferred)
            .and_then(|route| {
                store
                    .readiness(&LaunchRequest {
                        game: game.id.clone(),
                        route,
                        offline: false,
                        runtime_retry: None,
                    })
                    .ok()
            })
            .is_some_and(|launch| launch.ready() && !launch.pending.is_empty());
        if pending {
            return Some(game.id);
        }
        readiness.nothing_pending(id, &game.id, now);
    }
    None
}

/// The idle host's turn: the background warm-up to run now, for the first store with a
/// ready account that has a game with pending one-time work. Blocking (store reads and
/// the busy probe).
fn idle_turn(
    readiness: &Readiness,
    stores: &StoreRegistry,
    now: Instant,
    busy: &dyn Fn() -> bool,
) -> Option<Start> {
    let skip = readiness.idle_due(now, busy())?;
    for id in stores.ids() {
        if !readiness.account_ready(id.as_str()) {
            continue;
        }
        let Ok(store) = stores.get(id.as_str()) else {
            continue;
        };
        let Some(game) = pending_game(store.as_ref(), id.as_str(), &skip, readiness, now) else {
            continue;
        };
        // The look took time: a launch or a page that came meanwhile wins.
        return readiness.idle_start(now, busy(), id.as_str(), &game);
    }
    None
}

/// While the host is idle: installed games with pending one-time work are prepared one
/// at a time (`readiness::BACKGROUND_EVERY` apart), so a first launch is as short as a
/// later one.
pub(super) async fn idle_loop(shared: Arc<Shared>) {
    loop {
        tokio::time::sleep(IDLE_LOOK).await;
        if shared.shutting_down.load(Ordering::SeqCst) {
            break;
        }
        shared.hosting.quiet.wait().await;
        let Ok(stores) = shared.stores.store_registry() else {
            continue;
        };
        let start = blocking({
            let shared = shared.clone();
            move || {
                idle_turn(&shared.readiness, &stores, Instant::now(), &|| {
                    super::control::host_busy(&shared)
                })
            }
        })
        .await;
        match start {
            Some(start) => run(&shared, start),
            None => keep_last_played(&shared).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_daemon::lock;
    use crate::host_daemon::store_registry::HostPolicy;
    use mygs_store_contract::testing::TestStore;
    use mygs_store_contract::{
        Account, Capabilities, CloudRequest, CloudState, EvidenceRecord, InstallPlan,
        InstallRequest, JobAction, JobWorker, LaunchRecipe, Readiness as LaunchReadiness,
        RouteFacts, SignInInput, SignInStep, StoreGame, StoreIdentity, StoreResult,
    };
    use std::sync::Mutex;
    use std::time::Duration;

    #[derive(Default)]
    struct Script {
        /// Installed games, and whether their next launch has one-time work pending.
        games: Vec<(&'static str, bool)>,
        /// What `get_ready` answers, in order; `Ok` once they are used up.
        answers: Vec<StoreResult<()>>,
        calls: Vec<String>,
        probes: Vec<String>,
        /// Games with nothing to prepare, whatever their next launch does.
        plain: Vec<&'static str>,
    }

    /// A store with scripted readiness. Only what the readiness glue asks is answered.
    struct Fake(TestStore, Arc<Mutex<Script>>);

    impl Store for Fake {
        fn identity(&self) -> StoreIdentity {
            self.0.identity()
        }
        fn capabilities(&self) -> Capabilities {
            self.0.capabilities()
        }
        fn library(&self) -> StoreResult<Vec<StoreGame>> {
            let installed = self
                .0
                .library()?
                .into_iter()
                .find(|game| game.install == InstallState::Installed)
                .expect("the test store has an installed game");
            Ok(lock(&self.1)
                .games
                .iter()
                .map(|(id, _)| StoreGame {
                    id: (*id).into(),
                    ..installed.clone()
                })
                .collect())
        }
        fn route_facts(&self, game: &str, _: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
            lock(&self.1).probes.push(game.into());
            Ok(RouteFacts {
                game: game.into(),
                build: None,
                routes: vec![],
                preferred: Some("direct".into()),
            })
        }
        fn readiness(&self, request: &LaunchRequest) -> StoreResult<LaunchReadiness> {
            let pending = lock(&self.1)
                .games
                .iter()
                .any(|(id, pending)| *id == request.game && *pending);
            Ok(LaunchReadiness {
                route: request.route.clone(),
                checks: vec![],
                pending: pending.then(|| "work".into()).into_iter().collect(),
            })
        }
        fn get_ready(&self, game: Option<&str>, _: &dyn StopSignal) -> StoreResult<()> {
            let mut script = lock(&self.1);
            script.calls.push(game.unwrap_or("account").into());
            if script.answers.is_empty() {
                Ok(())
            } else {
                script.answers.remove(0)
            }
        }
        fn prepares(&self, game: &str) -> bool {
            let script = lock(&self.1);
            script.games.iter().any(|(id, _)| *id == game) && !script.plain.contains(&game)
        }
        fn account(&self) -> StoreResult<Account> {
            unreachable!("readiness never asks")
        }
        fn sign_in_step(&self, _: SignInInput) -> StoreResult<SignInStep> {
            unreachable!("readiness never asks")
        }
        fn sign_out(&self) -> StoreResult<()> {
            unreachable!("readiness never asks")
        }
        fn sync(&self) -> StoreResult<()> {
            unreachable!("readiness never asks")
        }
        fn plan_install(&self, _: &InstallRequest) -> StoreResult<InstallPlan> {
            unreachable!("readiness never asks")
        }
        fn job_worker(&self, _: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
            unreachable!("readiness never asks")
        }
        fn recipe(&self, _: &LaunchRequest) -> StoreResult<LaunchRecipe> {
            unreachable!("readiness never asks")
        }
        fn cloud(&self, _: &str, _: CloudRequest) -> StoreResult<CloudState> {
            unreachable!("readiness never asks")
        }
        fn extras(&self, _: Option<&str>) -> StoreResult<mygs_page::Description> {
            unreachable!("readiness never asks")
        }
        fn extra_action(
            &self,
            _: Option<&str>,
            _: &str,
            _: serde_json::Value,
        ) -> StoreResult<serde_json::Value> {
            unreachable!("readiness never asks")
        }
    }

    fn host(games: &[(&'static str, bool)]) -> (StoreRegistry, Arc<Mutex<Script>>, Readiness) {
        let script = Arc::new(Mutex::new(Script {
            games: games.to_vec(),
            ..Script::default()
        }));
        let stores = StoreRegistry::new();
        stores.register_store(
            Box::new(Fake(TestStore::new(), script.clone())),
            HostPolicy::default(),
        );
        (stores, script, Readiness::default())
    }

    /// Runs the warm-up the way `run` does: the store's `get_ready`, then `finished`.
    fn warm(stores: &StoreRegistry, readiness: &Readiness, start: &Start, now: Instant) {
        let result = stores
            .get(&start.store)
            .unwrap()
            .get_ready(Some(&start.game), start.stop.as_ref());
        readiness.finished(&result, now, false);
    }

    const STORE: &str = "test";
    const APART: Duration = readiness::BACKGROUND_EVERY;

    #[test]
    fn nothing_is_prepared_without_a_ready_account_or_beside_a_game() {
        let (stores, script, readiness) = host(&[("one", true)]);
        let now = Instant::now();
        let idle = || false;
        // The store's account is not ready: no page warm-up and no background turn.
        assert!(page_start(&readiness, STORE, "one", now, false).is_none());
        assert!(idle_turn(&readiness, &stores, now, &idle).is_none());
        assert!(
            lock(&script).probes.is_empty(),
            "a signed-out store was read"
        );
        readiness.account(STORE, true);
        // A game runs or starts on this host.
        assert!(page_start(&readiness, STORE, "one", now, true).is_none());
        assert!(idle_turn(&readiness, &stores, now, &|| true).is_none());
        let later = now + readiness::PAGE_FIRST;
        let start = page_start(&readiness, STORE, "one", later, false).expect("page warm-up");
        assert_eq!((start.store.as_str(), start.game.as_str()), (STORE, "one"));
        warm(&stores, &readiness, &start, later);
        assert_eq!(lock(&script).calls, ["one"]);
    }

    #[test]
    fn the_last_played_game_a_store_can_prepare_is_kept_whatever_was_played_after_it() {
        let (stores, script, readiness) = host(&[("one", false), ("two", false), ("plain", false)]);
        lock(&script).plain = vec!["plain"];
        let source = STORE;
        let played = |games: &[(&str, &str)]| {
            games
                .iter()
                .map(|(source, game)| ((*source).to_owned(), (*game).to_owned()))
                .collect::<Vec<_>>()
        };
        // An extension's game (no store), then a game with nothing to prepare, then two games.
        let games = played(&[
            ("someextension", "x"),
            (source, "plain"),
            (source, "gone"),
            (source, "one"),
            (source, "two"),
        ]);
        assert_eq!(kept_game(&readiness, &stores, games.clone()), None);
        readiness.account(STORE, true);
        assert_eq!(
            kept_game(&readiness, &stores, games),
            Some((STORE.into(), "one".into()))
        );
        assert_eq!(
            kept_game(
                &readiness,
                &stores,
                played(&[("someextension", "x"), (source, "plain")])
            ),
            None
        );
        assert!(lock(&script).calls.is_empty(), "looking prepared a game");
    }

    #[test]
    fn the_idle_host_prepares_pending_games_and_comes_back_to_what_it_could_not() {
        let (stores, script, readiness) = host(&[("plain", false), ("one", true), ("two", true)]);
        readiness.account(STORE, true);
        lock(&script).answers = vec![
            // The store is in use: "one" is not done.
            Err(StoreError::new(
                ErrorCategory::Conflict,
                codes::BUSY,
                "Store is in use",
            )),
        ];
        let idle = || false;
        let mut now = Instant::now();
        let turn = |now: Instant| {
            let start = idle_turn(&readiness, &stores, now, &idle)?;
            warm(&stores, &readiness, &start, now);
            Some(start.game)
        };
        // A game with nothing pending is passed over; the first with work is prepared.
        assert_eq!(turn(now).as_deref(), Some("one"));
        // Nothing in the five minutes after a background warm-up ended; "one" waits for
        // its retry as long.
        assert_eq!(turn(now + APART - Duration::from_secs(1)), None);
        now += APART;
        assert_eq!(turn(now).as_deref(), Some("one"), "the refused game again");
        now += APART;
        assert_eq!(turn(now).as_deref(), Some("two"));
        now += readiness::RETRY_MAX * 2;
        assert_eq!(turn(now), None, "a prepared game was prepared again");
        assert_eq!(lock(&script).calls, ["one", "one", "two"]);
    }

    #[test]
    fn a_game_becomes_pending_later_and_a_launch_meanwhile_wins() {
        let (stores, script, readiness) = host(&[("one", false)]);
        readiness.account(STORE, true);
        let now = Instant::now();
        assert!(idle_turn(&readiness, &stores, now, &|| false).is_none());
        // Its route changed (for example the store's own client closed).
        lock(&script).games = vec![("one", true)];
        let soon = now + readiness::RETRY_FIRST - Duration::from_secs(1);
        assert!(idle_turn(&readiness, &stores, soon, &|| false).is_none());
        let later = now + readiness::RETRY_FIRST;
        // A launch began while the store was read: the turn is given up.
        let asked = std::cell::Cell::new(0);
        let busy_at_start = || asked.replace(asked.get() + 1) > 0;
        assert!(idle_turn(&readiness, &stores, later, &busy_at_start).is_none());
        // A page opened in the last five minutes keeps the background away as well.
        readiness.asked(STORE, "nine", later, true);
        let inside = later + readiness::PAGE_FIRST - Duration::from_secs(1);
        assert!(idle_turn(&readiness, &stores, inside, &|| false).is_none());
        let start = idle_turn(&readiness, &stores, later + readiness::PAGE_FIRST, &|| {
            false
        })
        .expect("the game is prepared once the host is idle");
        assert_eq!(start.game, "one");
        assert!(lock(&script).calls.is_empty());
    }
}
