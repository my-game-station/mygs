//! The contract suite every store runs, and `TestStore`, an in-memory store that passes it.
//!
//! A store's tests call `run_contract_suite` with a factory that builds a fresh, signed-out
//! store plus the facts the suite needs (`ContractFixture`). Parts the fixture leaves out
//! (`installable`, `launchable`, `import_source`) are skipped.
//!
//! The runs for real store crates build their stores on mocked helpers:
//! a fake credential vault, a scripted sign-in helper and a temporary data root. They never
//! reach the network, a real account, the installed client or real game files.
//!
//! Failure messages name the check and step kinds only, never step contents.
use crate::*;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A fresh store and what the suite needs to drive it.
pub struct ContractFixture {
    /// Signed out, with nothing running.
    pub store: Box<dyn Store>,
    /// The inputs after `SignInInput::Start` that complete sign-in.
    pub sign_in: Vec<SignInInput>,
    /// A library game that is not installed and whose download and import can run in a test.
    pub installable: Option<String>,
    /// An installed library game whose launch facts can be read in a test.
    pub launchable: Option<String>,
    /// The library folder for planned installs.
    pub location: PathBuf,
    /// A folder with files of `installable` to import, when the store supports import.
    pub import_source: Option<PathBuf>,
    /// A second library folder (it may not exist yet) on the disk of `location`, for Move.
    pub move_to: Option<PathBuf>,
}

/// Collects reported progress.
#[derive(Default)]
pub struct RecordedProgress(pub Mutex<Vec<JobProgress>>);

impl ProgressSink for RecordedProgress {
    fn report(&self, progress: JobProgress) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(progress);
    }
}

/// A stop switch for worker runs.
#[derive(Default)]
pub struct StopSwitch(pub AtomicBool);

impl StopSwitch {
    pub fn on() -> Self {
        Self(AtomicBool::new(true))
    }
}

impl StopSignal for StopSwitch {
    fn stopped(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

const MISSING_GAME: &str = "contract-no-such-game";
const MISSING_ROUTE: &str = "contract-no-such-route";
const MISSING_ACTION: &str = "contract-no-such-action";
const MISSING_INSTALLATION: &str = "contract-no-such-installation";
const OTHER_BUILD: &str = "contract-other-build";

/// Runs every check on fresh fixtures. Panics with the check's name on the first failure.
/// Every error, blocker and readiness check the store returns meanwhile must use a shared
/// code with its documented category (`codes`).
pub fn run_contract_suite(factory: &dyn Fn() -> ContractFixture) {
    let checked = || {
        let fixture = factory();
        ContractFixture {
            store: Box::new(Coded(fixture.store)),
            ..fixture
        }
    };
    let factory: &dyn Fn() -> ContractFixture = &checked;
    identity_and_capabilities_are_stable(factory);
    library_is_well_formed(factory);
    undeclared_capabilities_answer_unsupported(factory);
    declared_capabilities_are_not_refused(factory);
    account_follows_the_state_machine(factory);
    install_moves_through_its_states(factory);
    install_follows_the_platform_choice(factory);
    cancel_without_data_removes_partial_install(factory);
    partial_data_is_listed_and_discarded(factory);
    import_adopts_files_on_disk(factory);
    repair_keeps_install(factory);
    move_changes_location(factory);
    move_refuses_bad_destination(factory);
    installation_choice_is_kept(factory);
    unknown_games_are_errors_not_unsupported(factory);
    launch_reads_route_evidence(factory);
    getting_ready_never_panics(factory);
    cloud_follows_its_declaration(factory);
    extras_are_well_formed(factory);
    client_update_is_well_formed(factory);
}

fn category<T>(result: &StoreResult<T>) -> Option<ErrorCategory> {
    result.as_ref().err().map(|e| e.category)
}

/// The result as text without contents: `ok` or the error's category and code.
fn outline<T>(result: &StoreResult<T>) -> String {
    match result {
        Ok(_) => "ok".into(),
        Err(e) => format!("{:?} {}", e.category, e.code),
    }
}

fn assert_unsupported<T>(check: &str, what: &str, result: StoreResult<T>) {
    if !matches!(&result, Err(e) if e.is_unsupported()) {
        panic!(
            "{check}: {what} must return Unsupported, got {}",
            outline(&result)
        );
    }
}

fn assert_refused_not_unsupported<T>(check: &str, what: &str, result: StoreResult<T>) {
    if !matches!(&result, Err(e) if !e.is_unsupported()) {
        panic!(
            "{check}: {what} must fail with a category other than Unsupported, got {}",
            outline(&result)
        );
    }
}

fn expect<T>(check: &str, what: &str, result: StoreResult<T>) -> T {
    match result {
        Ok(value) => value,
        Err(e) => panic!("{check}: {what} failed: {:?} {}", e.category, e.code),
    }
}

fn some_game(fixture: &ContractFixture) -> String {
    fixture
        .installable
        .clone()
        .or_else(|| fixture.launchable.clone())
        .or_else(|| {
            fixture
                .store
                .library()
                .ok()
                .and_then(|games| games.first().map(|g| g.id.clone()))
        })
        .unwrap_or_else(|| MISSING_GAME.into())
}

fn find_game(check: &str, store: &dyn Store, id: &str) -> StoreGame {
    expect(check, "library", store.library())
        .into_iter()
        .find(|g| g.id == id)
        .unwrap_or_else(|| panic!("{check}: {id} left the library"))
}

fn game_state(check: &str, store: &dyn Store, id: &str) -> InstallState {
    find_game(check, store, id).install
}

fn sign_in(check: &str, fixture: &ContractFixture) {
    if !fixture.store.capabilities().supports(Capability::Account) {
        return;
    }
    let mut last = expect(
        check,
        "sign-in start",
        fixture.store.sign_in_step(SignInInput::Start),
    );
    for input in fixture.sign_in.clone() {
        assert!(
            !matches!(last, SignInStep::Done { .. }),
            "{check}: sign-in finished before all inputs were given"
        );
        last = expect(
            check,
            &format!("sign-in after {}", last.kind()),
            fixture.store.sign_in_step(input),
        );
    }
    match last {
        SignInStep::Done { account } => assert_eq!(
            account.state,
            AccountState::Connected,
            "{check}: Done must carry a connected account"
        ),
        other => panic!(
            "{check}: sign-in did not finish, last step {}",
            other.kind()
        ),
    }
}

fn request(fixture: &ContractFixture, game: &str, action: JobAction) -> InstallRequest {
    InstallRequest {
        game: game.into(),
        action,
        location: Some(fixture.location.clone()),
        languages: vec![],
        platform: None,
        source: (action == JobAction::Import)
            .then(|| fixture.import_source.clone())
            .flatten(),
    }
}

fn run(
    check: &str,
    store: &dyn Store,
    plan: &InstallPlan,
    stop: &StopSwitch,
    cancelled: bool,
) -> (StoreResult<JobOutcome>, Vec<JobProgress>) {
    let worker = expect(
        check,
        &format!("job_worker({:?})", plan.action),
        store.job_worker(plan.action),
    );
    let progress = RecordedProgress::default();
    let input = JobInput {
        id: format!("contract-{:?}", plan.action),
        game: plan.game.clone(),
        action: plan.action,
        payload: plan.payload.clone(),
        progress: JobProgress::default(),
        cancelled,
        keep_data: false,
    };
    let result = worker.run(&input, &progress, stop);
    let reported = progress.0.into_inner().unwrap_or_else(|e| e.into_inner());
    (result, reported)
}

fn completed(check: &str, what: &str, result: &StoreResult<JobOutcome>) {
    if !matches!(result, Ok(JobOutcome::Completed(_))) {
        panic!("{check}: {what} did not complete: {}", outline(result));
    }
}

fn plan_for(check: &str, fixture: &ContractFixture, request: &InstallRequest) -> InstallPlan {
    let action = request.action;
    let plan = expect(
        check,
        &format!("plan {action:?}"),
        fixture.store.plan_install(request),
    );
    assert_eq!(plan.game, request.game, "{check}: plan names another game");
    assert_eq!(plan.action, action, "{check}: plan names another action");
    plan
}

fn plan(check: &str, fixture: &ContractFixture, game: &str, action: JobAction) -> InstallPlan {
    plan_for(check, fixture, &request(fixture, game, action))
}

fn launch(game: &str, route: &str, offline: bool) -> LaunchRequest {
    LaunchRequest {
        game: game.into(),
        route: route.into(),
        offline,
        runtime_retry: None,
    }
}

/// Identity and declarations do not change between calls.
pub fn identity_and_capabilities_are_stable(factory: &dyn Fn() -> ContractFixture) {
    let check = "identity_and_capabilities_are_stable";
    let fixture = factory();
    let identity = fixture.store.identity();
    assert!(!identity.name.trim().is_empty(), "{check}: empty name");
    assert!(!identity.icon.trim().is_empty(), "{check}: empty icon");
    assert_eq!(
        identity,
        fixture.store.identity(),
        "{check}: identity changed"
    );
    assert_eq!(
        fixture.store.capabilities(),
        fixture.store.capabilities(),
        "{check}: capabilities changed"
    );
}

/// Stable unique ids, titles, platforms, installations, and the fixture's games in
/// the right states.
pub fn library_is_well_formed(factory: &dyn Fn() -> ContractFixture) {
    let check = "library_is_well_formed";
    let fixture = factory();
    let games = expect(check, "library", fixture.store.library());
    let mut ids = BTreeSet::new();
    for game in &games {
        assert!(!game.id.is_empty(), "{check}: empty game id");
        assert!(
            ids.insert(game.id.clone()),
            "{check}: duplicate id {}",
            game.id
        );
        assert!(
            !game.title.trim().is_empty(),
            "{check}: {} has no title",
            game.id
        );
        assert!(
            !game.platforms.is_empty(),
            "{check}: {} lists no platform",
            game.id
        );
        assert!(
            game.ids.len() <= crate::identity::MAX_IDS,
            "{check}: {} has too many ids",
            game.id
        );
        for (n, id) in game.ids.iter().enumerate() {
            if let Err(e) = crate::check_id(id) {
                panic!("{check}: {} has a bad id {}: {e}", game.id, id.scheme);
            }
            assert!(
                !game.ids[..n].contains(id),
                "{check}: {} repeats id {}",
                game.id,
                id.scheme
            );
        }
        let installations: BTreeSet<_> = game.installations.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            installations.len(),
            game.installations.len(),
            "{check}: {} has duplicate installation ids",
            game.id
        );
        if let Some(selected) = &game.selected_installation {
            assert!(
                installations.contains(selected.as_str()),
                "{check}: {} selects an installation it does not list",
                game.id
            );
        }
    }
    if let Some(id) = &fixture.installable {
        assert_eq!(
            game_state(check, &*fixture.store, id),
            InstallState::NotInstalled,
            "{check}: installable game"
        );
    }
    if let Some(id) = &fixture.launchable {
        let state = game_state(check, &*fixture.store, id);
        assert!(
            matches!(
                state,
                InstallState::Installed | InstallState::UpdateAvailable
            ),
            "{check}: launchable game is {state:?}"
        );
    }
    let synced = fixture.store.sync();
    assert!(
        matches!(
            category(&synced),
            None | Some(ErrorCategory::Temporary | ErrorCategory::Account)
        ),
        "{check}: sync may only fail as temporary or account, got {}",
        outline(&synced)
    );
}

/// What a store does not declare answers Unsupported, never a fake success.
pub fn undeclared_capabilities_answer_unsupported(factory: &dyn Fn() -> ContractFixture) {
    let check = "undeclared_capabilities_answer_unsupported";
    let fixture = factory();
    let store = &*fixture.store;
    let declared = store.capabilities();
    let game = some_game(&fixture);
    for capability in Capability::ALL
        .into_iter()
        .filter(|c| !declared.supports(*c))
    {
        match capability {
            Capability::Account => {
                assert_unsupported(check, "account", store.account());
                assert_unsupported(
                    check,
                    "sign_in_step",
                    store.sign_in_step(SignInInput::Start),
                );
                assert_unsupported(check, "sign_out", store.sign_out());
            }
            Capability::Launch => {
                assert_unsupported(check, "route_facts", store.route_facts(&game, &[]));
                assert_unsupported(
                    check,
                    "readiness",
                    store.readiness(&launch(&game, MISSING_ROUTE, false)),
                );
                assert_unsupported(
                    check,
                    "recipe",
                    store.recipe(&launch(&game, MISSING_ROUTE, false)),
                );
            }
            Capability::Installations => {
                assert_unsupported(
                    check,
                    "select_installation",
                    store.select_installation(&game, None),
                );
            }
            _ => {
                let action = JobAction::ALL
                    .into_iter()
                    .find(|a| Capability::from(*a) == capability)
                    .expect("every remaining capability is a job action");
                assert_unsupported(
                    check,
                    &format!("job_worker({action:?})"),
                    store.job_worker(action),
                );
                assert_unsupported(
                    check,
                    &format!("plan_install({action:?})"),
                    store.plan_install(&request(&fixture, &game, action)),
                );
            }
        }
    }
    if declared.cloud == CloudCapability::None {
        for request in [
            CloudRequest::State,
            CloudRequest::DownloadBeforeLaunch,
            CloudRequest::UploadAfterExit,
            CloudRequest::Resolve(CloudChoice::Local),
        ] {
            assert_unsupported(
                check,
                &format!("cloud({request:?})"),
                store.cloud(&game, request),
            );
        }
    }
    assert_unsupported(
        check,
        "extra_action(unknown)",
        store.extra_action(None, MISSING_ACTION, serde_json::Value::Null),
    );
}

/// What a store declares it must not refuse as Unsupported.
pub fn declared_capabilities_are_not_refused(factory: &dyn Fn() -> ContractFixture) {
    let check = "declared_capabilities_are_not_refused";
    let fixture = factory();
    let declared = fixture.store.capabilities();
    for action in JobAction::ALL {
        if declared.supports(action.into()) {
            expect(
                check,
                &format!("declared {action:?} worker"),
                fixture.store.job_worker(action),
            );
        }
    }
    if declared.supports(Capability::Account) {
        let account = fixture.store.account();
        assert!(
            !matches!(category(&account), Some(ErrorCategory::Unsupported)),
            "{check}: account {}",
            outline(&account)
        );
    }
    expect(check, "extras", fixture.store.extras(None));
}

/// Signed out, start, cancel, sign in, sign out, sign out again.
pub fn account_follows_the_state_machine(factory: &dyn Fn() -> ContractFixture) {
    let check = "account_follows_the_state_machine";
    let fixture = factory();
    let store = &*fixture.store;
    if !store.capabilities().supports(Capability::Account) {
        return;
    }
    let state = |when: &str| expect(check, &format!("account {when}"), store.account()).state;
    assert_eq!(
        state("at start"),
        AccountState::SignedOut,
        "{check}: fresh store"
    );
    let early = store.sign_in_step(SignInInput::Code {
        code: Secret::new("000000"),
    });
    assert_refused_not_unsupported(check, "a code before Start", early);

    let first = expect(check, "start", store.sign_in_step(SignInInput::Start));
    assert!(
        !matches!(first, SignInStep::Done { .. }),
        "{check}: Start signed in without input"
    );
    expect(check, "cancel", store.sign_in_step(SignInInput::Cancel));
    assert_eq!(
        state("after cancel"),
        AccountState::SignedOut,
        "{check}: cancel"
    );

    sign_in(check, &fixture);
    assert_eq!(
        state("after sign-in"),
        AccountState::Connected,
        "{check}: sign-in"
    );
    expect(check, "sign out", store.sign_out());
    assert_eq!(
        state("after sign-out"),
        AccountState::SignedOut,
        "{check}: sign-out"
    );
    expect(check, "second sign out", store.sign_out());
}

/// Not installed, installed by the download worker, verified,
/// uninstalled.
pub fn install_moves_through_its_states(factory: &dyn Fn() -> ContractFixture) {
    let check = "install_moves_through_its_states";
    let fixture = factory();
    let store = &*fixture.store;
    let declared = store.capabilities();
    let Some(game) = fixture.installable.clone() else {
        return;
    };
    if !declared.supports(Capability::Download) {
        return;
    }
    sign_in(check, &fixture);
    let download = plan(check, &fixture, &game, JobAction::Download);
    assert!(
        !download.locations.is_empty(),
        "{check}: download plan has no location"
    );
    let (result, reported) = run(check, store, &download, &StopSwitch::default(), false);
    completed(check, "download", &result);
    assert!(
        !reported.is_empty(),
        "{check}: download reported no progress"
    );
    let installed = find_game(check, store, &game);
    assert_eq!(
        installed.install,
        InstallState::Installed,
        "{check}: after download"
    );
    assert_eq!(
        installed.owner,
        Some(InstallOwner::Mygs),
        "{check}: a downloaded game is owned by MyGS"
    );

    if declared.supports(Capability::Verify) {
        let verify = plan(check, &fixture, &game, JobAction::Verify);
        let (result, _) = run(check, store, &verify, &StopSwitch::default(), false);
        completed(check, "verify", &result);
        assert_eq!(
            game_state(check, store, &game),
            InstallState::Installed,
            "{check}: after verify"
        );
    }
    if declared.supports(Capability::Uninstall) {
        let uninstall = plan(check, &fixture, &game, JobAction::Uninstall);
        let (result, _) = run(check, store, &uninstall, &StopSwitch::default(), false);
        completed(check, "uninstall", &result);
        assert_eq!(
            game_state(check, store, &game),
            InstallState::NotInstalled,
            "{check}: after uninstall"
        );
    }
}

/// Every listed platform can be planned; an unlisted one is refused, not faked.
pub fn install_follows_the_platform_choice(factory: &dyn Fn() -> ContractFixture) {
    let check = "install_follows_the_platform_choice";
    let fixture = factory();
    let Some(game) = fixture.installable.clone() else {
        return;
    };
    if !fixture.store.capabilities().supports(Capability::Download) {
        return;
    }
    sign_in(check, &fixture);
    let platforms = find_game(check, &*fixture.store, &game).platforms;
    for platform in &platforms {
        let mut chosen = request(&fixture, &game, JobAction::Download);
        chosen.platform = Some(*platform);
        plan_for(check, &fixture, &chosen);
    }
    let missing = [Platform::Linux, Platform::Windows, Platform::Macos]
        .into_iter()
        .find(|p| !platforms.contains(p));
    if let Some(platform) = missing {
        let mut chosen = request(&fixture, &game, JobAction::Download);
        chosen.platform = Some(platform);
        assert_refused_not_unsupported(
            check,
            "plan for an unlisted platform",
            fixture.store.plan_install(&chosen),
        );
    }
}

/// A stopped download is not installed, and the cancel run without `keep_data`
/// removes its partial data.
pub fn cancel_without_data_removes_partial_install(factory: &dyn Fn() -> ContractFixture) {
    let check = "cancel_without_data_removes_partial_install";
    let fixture = factory();
    let store = &*fixture.store;
    let Some(game) = fixture.installable.clone() else {
        return;
    };
    if !store.capabilities().supports(Capability::Download) {
        return;
    }
    sign_in(check, &fixture);
    let download = plan(check, &fixture, &game, JobAction::Download);
    let (result, _) = run(check, store, &download, &StopSwitch::on(), false);
    assert!(
        matches!(result, Ok(JobOutcome::Stopped)),
        "{check}: a stopped download ended {}",
        outline(&result)
    );
    assert_ne!(
        game_state(check, store, &game),
        InstallState::Installed,
        "{check}: stopped yet installed"
    );
    let (result, _) = run(check, store, &download, &StopSwitch::default(), true);
    expect(check, "cancel run", result);
    assert_eq!(
        game_state(check, store, &game),
        InstallState::NotInstalled,
        "{check}: partial data kept"
    );
}

/// Never asks to stop.
struct NeverStop;

impl mygs_library::sweep::Stop for NeverStop {
    fn stop(&self) -> bool {
        false
    }
}

/// Partial data is listed per game unless the game is busy, an installed game is never
/// listed, and a discard removes it, once, and nothing else.
pub fn partial_data_is_listed_and_discarded(factory: &dyn Fn() -> ContractFixture) {
    let check = "partial_data_is_listed_and_discarded";
    let fixture = factory();
    let store = &*fixture.store;
    let listed = |busy: &[&str]| -> Vec<String> {
        let busy = busy.iter().map(|game| game.to_string()).collect();
        expect(check, "partial data", store.partial_data(&busy))
            .into_iter()
            .map(|entry| entry.game)
            .collect()
    };
    assert!(
        listed(&[]).is_empty(),
        "{check}: a fresh store lists partial data"
    );
    let nothing = expect(
        check,
        "discard with nothing partial",
        store.discard_partial_data(MISSING_GAME, &NeverStop),
    );
    assert_eq!(
        nothing,
        mygs_library::sweep::Swept::default(),
        "{check}: a discard with nothing partial removed something"
    );
    let Some(game) = fixture.installable.clone() else {
        return;
    };
    if !store.capabilities().supports(Capability::Download) {
        return;
    }
    sign_in(check, &fixture);
    let download = plan(check, &fixture, &game, JobAction::Download);
    let (result, _) = run(check, store, &download, &StopSwitch::on(), false);
    assert!(
        matches!(result, Ok(JobOutcome::Stopped)),
        "{check}: a stopped download ended {}",
        outline(&result)
    );
    assert!(
        !listed(&[&game]).contains(&game),
        "{check}: a busy game is listed"
    );
    // A store whose stopped download wrote nothing yet lists nothing; the discard is then
    // the one with nothing partial.
    let partial = listed(&[]).contains(&game);
    let swept = expect(
        check,
        "discard",
        store.discard_partial_data(&game, &NeverStop),
    );
    assert!(
        !swept.stopped && swept.failed == 0 && (swept.removed > 0) == partial,
        "{check}: the discard answered removed={} failed={} stopped={} for listed={partial}",
        swept.removed,
        swept.failed,
        swept.stopped
    );
    assert!(listed(&[]).is_empty(), "{check}: listed after the discard");
    assert_eq!(
        game_state(check, store, &game),
        InstallState::NotInstalled,
        "{check}: after the discard"
    );
    let (result, _) = run(check, store, &download, &StopSwitch::default(), false);
    completed(check, "download after the discard", &result);
    assert!(
        listed(&[]).is_empty(),
        "{check}: an installed game is listed"
    );
    let swept = expect(
        check,
        "discard of an installed game",
        store.discard_partial_data(&game, &NeverStop),
    );
    assert_eq!(swept.removed, 0, "{check}: installed files were removed");
    assert_eq!(
        game_state(check, store, &game),
        InstallState::Installed,
        "{check}: installed game after a discard"
    );
}

/// Import adopts files on disk and needs a source.
pub fn import_adopts_files_on_disk(factory: &dyn Fn() -> ContractFixture) {
    let check = "import_adopts_files_on_disk";
    let fixture = factory();
    let store = &*fixture.store;
    let (Some(game), Some(_)) = (fixture.installable.clone(), fixture.import_source.clone()) else {
        return;
    };
    if !store.capabilities().supports(Capability::Import) {
        return;
    }
    sign_in(check, &fixture);
    let mut without = request(&fixture, &game, JobAction::Import);
    without.source = None;
    assert_refused_not_unsupported(
        check,
        "import without a source",
        store.plan_install(&without),
    );
    let import = plan(check, &fixture, &game, JobAction::Import);
    let (result, _) = run(check, store, &import, &StopSwitch::default(), false);
    completed(check, "import", &result);
    assert_eq!(
        game_state(check, store, &game),
        InstallState::Installed,
        "{check}: after import"
    );
}

/// A downloaded copy of `installable`, signed in, when the store declares Download and
/// `action`; its MyGS installation path when the library lists one.
fn downloaded(
    check: &str,
    fixture: &ContractFixture,
    action: Capability,
) -> Option<(String, Option<PathBuf>)> {
    let store = &*fixture.store;
    let game = fixture.installable.clone()?;
    let declared = store.capabilities();
    if !declared.supports(Capability::Download) || !declared.supports(action) {
        return None;
    }
    sign_in(check, fixture);
    let download = plan(check, fixture, &game, JobAction::Download);
    let (result, _) = run(check, store, &download, &StopSwitch::default(), false);
    completed(check, "download", &result);
    let path = mygs_path(check, store, &game);
    Some((game, path))
}

fn mygs_path(check: &str, store: &dyn Store, game: &str) -> Option<PathBuf> {
    find_game(check, store, game)
        .installations
        .into_iter()
        .find(|i| i.owner == InstallOwner::Mygs)
        .map(|i| i.path)
}

/// Repair leaves the game installed, at the same place and launchable.
pub fn repair_keeps_install(factory: &dyn Fn() -> ContractFixture) {
    let check = "repair_keeps_install";
    let fixture = factory();
    let store = &*fixture.store;
    let Some((game, path)) = downloaded(check, &fixture, Capability::Repair) else {
        return;
    };
    let repair = plan(check, &fixture, &game, JobAction::Repair);
    let (result, _) = run(check, store, &repair, &StopSwitch::default(), false);
    completed(check, "repair", &result);
    assert_eq!(
        game_state(check, store, &game),
        InstallState::Installed,
        "{check}: after repair"
    );
    assert_eq!(
        mygs_path(check, store, &game),
        path,
        "{check}: repair moved it"
    );
    if store.capabilities().supports(Capability::Launch) {
        expect(
            check,
            "route facts after repair",
            store.route_facts(&game, &[]),
        );
    }
}

/// Move puts the install under `move_to` with its folder name, still installed, and the old
/// folder is gone.
pub fn move_changes_location(factory: &dyn Fn() -> ContractFixture) {
    let check = "move_changes_location";
    let fixture = factory();
    let store = &*fixture.store;
    let Some(destination) = fixture.move_to.clone() else {
        return;
    };
    let Some((game, before)) = downloaded(check, &fixture, Capability::Move) else {
        return;
    };
    let mut request = request(&fixture, &game, JobAction::Move);
    request.location = Some(destination.clone());
    let moving = plan_for(check, &fixture, &request);
    let (result, _) = run(check, store, &moving, &StopSwitch::default(), false);
    completed(check, "move", &result);
    assert_eq!(
        game_state(check, store, &game),
        InstallState::Installed,
        "{check}: after move"
    );
    let (Some(before), Some(after)) = (before, mygs_path(check, store, &game)) else {
        return;
    };
    let root = destination.canonicalize().unwrap_or(destination);
    assert!(
        after.starts_with(&root),
        "{check}: not under the destination"
    );
    assert_eq!(
        after.file_name(),
        before.file_name(),
        "{check}: the folder name changed"
    );
    if before.is_absolute() && after.exists() {
        assert!(!before.exists(), "{check}: the old folder is kept");
    }
}

/// A Move into the install itself or into a folder MyGS cannot write is refused with
/// `invalid-request` or `storage-full` before anything moves (Review Focus 1).
pub fn move_refuses_bad_destination(factory: &dyn Fn() -> ContractFixture) {
    let check = "move_refuses_bad_destination";
    let fixture = factory();
    let store = &*fixture.store;
    let Some((game, Some(path))) = downloaded(check, &fixture, Capability::Move) else {
        return;
    };
    let on_disk = path.is_dir();
    let inside = path.join("contract-inside");
    let locked = std::env::temp_dir().join(format!(
        "mygs-contract-locked-{}-{}",
        std::process::id(),
        LOCKED.fetch_add(1, Ordering::SeqCst)
    ));
    if on_disk {
        std::fs::create_dir_all(&inside).expect("inside folder");
    }
    std::fs::create_dir_all(&locked).expect("locked folder");
    set_mode(&locked, 0o500);
    for destination in [inside.clone(), locked.clone()] {
        let mut request = request(&fixture, &game, JobAction::Move);
        request.location = Some(destination);
        let result = store.plan_install(&request);
        let code = result.as_ref().err().map(|e| e.code.as_str());
        assert!(
            matches!(code, Some(codes::INVALID_REQUEST | codes::STORAGE_FULL)),
            "{check}: a bad destination answered {}",
            outline(&result)
        );
    }
    set_mode(&locked, 0o700);
    let _ = std::fs::remove_dir_all(&locked);
    if on_disk {
        let _ = std::fs::remove_dir(&inside);
        assert!(path.is_dir(), "{check}: the install left its folder");
    }
    assert_eq!(
        mygs_path(check, store, &game),
        Some(path),
        "{check}: path changed"
    );
    assert_eq!(
        game_state(check, store, &game),
        InstallState::Installed,
        "{check}: after the refusals"
    );
}

static LOCKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn set_mode(path: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("folder mode");
}

/// The owner's installation choice is kept and can be cleared; unknown ids are refused.
pub fn installation_choice_is_kept(factory: &dyn Fn() -> ContractFixture) {
    let check = "installation_choice_is_kept";
    let fixture = factory();
    let store = &*fixture.store;
    let Some(game) = fixture.launchable.clone() else {
        return;
    };
    if !store.capabilities().supports(Capability::Installations) {
        return;
    }
    let installations = find_game(check, store, &game).installations;
    let Some(last) = installations.last() else {
        return;
    };
    expect(
        check,
        "select",
        store.select_installation(&game, Some(&last.id)),
    );
    assert_eq!(
        find_game(check, store, &game)
            .selected_installation
            .as_deref(),
        Some(last.id.as_str()),
        "{check}: choice not kept"
    );
    assert_refused_not_unsupported(
        check,
        "select an unknown installation",
        store.select_installation(&game, Some(MISSING_INSTALLATION)),
    );
    expect(check, "clear", store.select_installation(&game, None));
    assert_eq!(
        find_game(check, store, &game).selected_installation,
        None,
        "{check}: choice not cleared"
    );
}

/// Missing games fail with a real category; Unsupported is only for undeclared parts.
pub fn unknown_games_are_errors_not_unsupported(factory: &dyn Fn() -> ContractFixture) {
    let check = "unknown_games_are_errors_not_unsupported";
    let fixture = factory();
    let store = &*fixture.store;
    let declared = store.capabilities();
    sign_in(check, &fixture);
    if declared.supports(Capability::Download) {
        assert_refused_not_unsupported(
            check,
            "plan_install(unknown)",
            store.plan_install(&request(&fixture, MISSING_GAME, JobAction::Download)),
        );
    }
    if declared.supports(Capability::Launch) {
        assert_refused_not_unsupported(
            check,
            "route_facts(unknown)",
            store.route_facts(MISSING_GAME, &[]),
        );
        assert_refused_not_unsupported(
            check,
            "recipe(unknown)",
            store.recipe(&launch(MISSING_GAME, MISSING_ROUTE, false)),
        );
    }
    if declared.supports(Capability::Installations) {
        assert_refused_not_unsupported(
            check,
            "select_installation(unknown)",
            store.select_installation(MISSING_GAME, None),
        );
    }
    if declared.cloud == CloudCapability::StoreCloud {
        assert_refused_not_unsupported(
            check,
            "cloud(unknown)",
            store.cloud(MISSING_GAME, CloudRequest::State),
        );
    }
}

/// Getting ready is safe to ask at any time. Signed out, for an unknown game and after
/// sign-in it answers `Ok` or a typed error with a stable code (`Coded` checks the code).
/// A game it cannot prepare now is `busy` or temporary, never a failure for good, and a
/// stop that is already set starts nothing: `Ok` (nothing to prepare) or `cancelled`.
pub fn getting_ready_never_panics(factory: &dyn Fn() -> ContractFixture) {
    let check = "getting_ready_never_panics";
    let fixture = factory();
    let store = &*fixture.store;
    let stop = StopSwitch::default();
    let _ = store.get_ready(None, &stop);
    let _ = store.get_ready(Some(MISSING_GAME), &stop);
    sign_in(check, &fixture);
    let _ = store.get_ready(None, &stop);
    let _ = store.get_ready(Some(MISSING_GAME), &stop);
    let game = some_game(&fixture);
    if let Err(error) = store.get_ready(Some(&game), &StopSwitch::on()) {
        assert_eq!(
            error.category,
            ErrorCategory::Cancelled,
            "{check}: a stop that is already set answered {error:?}"
        );
    }
    // The host asks again later after these categories only, so nothing else may stand
    // for "not now" (a missing service, a core in use).
    if let Err(error) = store.get_ready(Some(&game), &stop) {
        assert!(
            matches!(
                error.category,
                ErrorCategory::Temporary | ErrorCategory::Conflict
            ),
            "{check}: a game that cannot be prepared now answered {error:?}"
        );
    }
}

/// A signed-out store starts nothing. `account`, `library` and `get_ready` (the
/// calls the host makes in the background whatever the account) read local state only.
/// `started` counts the processes the store's fixture has started (its helper, core or
/// tool stand-ins log each start); it must stay at zero. Not part of `run_contract_suite`,
/// which has no process probe: each store calls it with its own.
pub fn signed_out_starts_nothing(fixture: ContractFixture, started: &dyn Fn() -> usize) {
    let check = "signed_out_starts_nothing";
    let store = &*fixture.store;
    assert_eq!(started(), 0, "{check}: the fixture started a process");
    if store.capabilities().supports(Capability::Account) {
        let account = expect(check, "account", store.account());
        assert_eq!(
            account.state,
            AccountState::SignedOut,
            "{check}: fresh store"
        );
    }
    expect(check, "library", store.library());
    let stop = StopSwitch::default();
    let _ = store.get_ready(None, &stop);
    if let Some(game) = fixture.launchable.as_deref() {
        let _ = store.get_ready(Some(game), &stop);
    }
    assert_eq!(
        started(),
        0,
        "{check}: a signed-out store started a process"
    );
}

/// Routes are listed, readiness and recipes follow the route, offline
/// launches have a recipe, and the store reads evidence for the installed build only.
pub fn launch_reads_route_evidence(factory: &dyn Fn() -> ContractFixture) {
    let check = "launch_reads_route_evidence";
    let fixture = factory();
    let store = &*fixture.store;
    let Some(game) = fixture.launchable.clone() else {
        return;
    };
    if !store.capabilities().supports(Capability::Launch) {
        return;
    }
    sign_in(check, &fixture);
    let facts = expect(check, "route facts", store.route_facts(&game, &[]));
    assert_eq!(facts.game, game, "{check}: facts name another game");
    assert!(!facts.routes.is_empty(), "{check}: no routes");
    let ids: BTreeSet<_> = facts.routes.iter().map(|r| r.id.clone()).collect();
    assert_eq!(
        ids.len(),
        facts.routes.len(),
        "{check}: duplicate route ids"
    );
    if let Some(preferred) = &facts.preferred {
        assert!(
            ids.contains(preferred),
            "{check}: preferred route {preferred} is not listed"
        );
    }
    for route in &facts.routes {
        assert!(
            !route.label.trim().is_empty(),
            "{check}: route {} has no label",
            route.id
        );
        assert_eq!(
            route.evidence,
            RouteEvidence::default(),
            "{check}: evidence without records"
        );
    }
    let route = facts
        .routes
        .iter()
        .find(|r| r.available())
        .unwrap_or_else(|| panic!("{check}: no available route for {game}"))
        .id
        .clone();
    let readiness = expect(
        check,
        "readiness",
        store.readiness(&launch(&game, &route, false)),
    );
    assert_eq!(
        readiness.route, route,
        "{check}: readiness names another route"
    );
    assert!(readiness.ready(), "{check}: installed game not ready");
    for offline in [false, true] {
        let recipe = expect(
            check,
            &format!("recipe offline={offline}"),
            store.recipe(&launch(&game, &route, offline)),
        );
        assert_eq!(recipe.route, route, "{check}: recipe names another route");
        assert!(
            !recipe.executable.as_os_str().is_empty(),
            "{check}: recipe has no executable"
        );
    }
    assert_refused_not_unsupported(
        check,
        "recipe(unknown route)",
        store.recipe(&launch(&game, MISSING_ROUTE, false)),
    );
    assert_refused_not_unsupported(
        check,
        "readiness(unknown route)",
        store.readiness(&launch(&game, MISSING_ROUTE, false)),
    );

    let record = |build: Option<String>, launch: Evidence, at: u64| EvidenceRecord {
        game: game.clone(),
        build,
        route: route.clone(),
        launch,
        failure: None,
        cloud: Evidence::Unknown,
        online: Evidence::Unknown,
        anti_cheat: Evidence::Unknown,
        at,
    };
    let evidence = [
        record(facts.build.clone(), Evidence::Working, 10),
        record(Some(OTHER_BUILD.into()), Evidence::Unsupported, 20),
    ];
    let read = expect(
        check,
        "route facts with evidence",
        store.route_facts(&game, &evidence),
    );
    let seen = read
        .routes
        .iter()
        .find(|r| r.id == route)
        .unwrap_or_else(|| panic!("{check}: route {route} disappeared"));
    assert_eq!(
        seen.evidence.launch,
        Evidence::Working,
        "{check}: evidence for this build was not read, or another build's was"
    );
    assert_eq!(
        seen.evidence.cloud,
        Evidence::Unknown,
        "{check}: launch evidence implied cloud support"
    );
}

/// With store cloud, state, sync at launch and exit, and resolving work.
pub fn cloud_follows_its_declaration(factory: &dyn Fn() -> ContractFixture) {
    let check = "cloud_follows_its_declaration";
    let fixture = factory();
    let store = &*fixture.store;
    let Some(game) = fixture.launchable.clone() else {
        return;
    };
    if store.capabilities().cloud != CloudCapability::StoreCloud {
        return;
    }
    sign_in(check, &fixture);
    for request in [
        CloudRequest::State,
        CloudRequest::DownloadBeforeLaunch,
        CloudRequest::UploadAfterExit,
    ] {
        expect(
            check,
            &format!("cloud {request:?}"),
            store.cloud(&game, request),
        );
    }
    for choice in [CloudChoice::Local, CloudChoice::Remote] {
        let resolved = store.cloud(&game, CloudRequest::Resolve(choice));
        assert!(
            !matches!(category(&resolved), Some(ErrorCategory::Unsupported)),
            "{check}: a declared cloud refused Resolve({choice:?}) as unsupported"
        );
        if let Ok(CloudState::Conflict { .. }) = resolved {
            panic!("{check}: Resolve({choice:?}) left a conflict");
        }
    }
}

/// Extras have unique keys and ids and labels the client can show.
/// `client_update` reads only: a game that is not installed has none, and any update it
/// reports has sane byte counts.
pub fn client_update_is_well_formed(factory: &dyn Fn() -> ContractFixture) {
    let check = "client_update_is_well_formed";
    let fixture = factory();
    let store = &*fixture.store;
    for game in expect(check, "library", store.library()) {
        let update = expect(check, "client_update", store.client_update(&game.id));
        if game.install == InstallState::NotInstalled {
            assert!(update.is_none(), "{check}: {} is not installed", game.id);
        }
        if let Some(progress) = update {
            if let (Some(done), Some(total)) = (progress.done, progress.total) {
                assert!(done <= total, "{check}: {} done past total", game.id);
            }
            assert!(
                progress.fraction.is_none_or(|f| (0.0..=1.0).contains(&f)),
                "{check}: {} fraction out of range",
                game.id
            );
        }
    }
}

pub fn extras_are_well_formed(factory: &dyn Fn() -> ContractFixture) {
    let check = "extras_are_well_formed";
    let fixture = factory();
    let known_game = fixture
        .launchable
        .as_deref()
        .or(fixture.installable.as_deref());
    for game in std::iter::once(None).chain(known_game.map(Some)) {
        let page = expect(check, "extras", fixture.store.extras(game));
        let ids = |page: &mygs_page::Description| {
            page.sections
                .iter()
                .filter_map(|section| {
                    // A store-wide panel launch button belongs to the extension page: the
                    // store page drops it, and a panel it leaves empty.
                    let items = section
                        .items
                        .iter()
                        .filter(|item| {
                            game.is_some()
                                || section.surface != mygs_page::Surface::Panel
                                || !matches!(
                                    item.kind,
                                    mygs_page::Kind::Button { launch: true, .. }
                                )
                        })
                        .map(|item| item.id.clone())
                        .collect::<Vec<_>>();
                    (items.len() == section.items.len() || !items.is_empty())
                        .then(|| (section.id.clone(), items))
                })
                .collect::<Vec<_>>()
        };
        let expected_ids = ids(&page);
        let (sanitized, warnings) = crate::sanitize_extras(game, page).unwrap();
        assert!(warnings.is_empty(), "{check}: {warnings:?}");
        assert_eq!(ids(&sanitized), expected_ids);
    }
}

/// Fails on a code outside `codes`, or a code with another category than its documented one.
fn coded<T>(what: &str, result: StoreResult<T>) -> StoreResult<T> {
    if let Err(error) = &result
        && let Err(wrong) = codes::check(error)
    {
        panic!("{what}: {wrong}");
    }
    result
}

/// The store under test, with every answer checked against the codes table.
struct Coded(Box<dyn Store>);

struct CodedWorker(Arc<dyn JobWorker>);

impl JobWorker for CodedWorker {
    fn run(
        &self,
        job: &JobInput,
        progress: &dyn ProgressSink,
        stop: &dyn StopSignal,
    ) -> StoreResult<JobOutcome> {
        coded("job worker", self.0.run(job, progress, stop))
    }
}

fn coded_blockers(what: &str, blockers: &[Blocker]) {
    for blocker in blockers {
        if let Err(wrong) = codes::check_pair(&blocker.code, blocker.category) {
            panic!("{what} blocker: {wrong}");
        }
    }
}

impl Store for Coded {
    fn identity(&self) -> StoreIdentity {
        self.0.identity()
    }
    fn capabilities(&self) -> Capabilities {
        self.0.capabilities()
    }
    fn account(&self) -> StoreResult<Account> {
        coded("account", self.0.account())
    }
    fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
        coded("sign_in_step", self.0.sign_in_step(input))
    }
    fn sign_out(&self) -> StoreResult<()> {
        coded("sign_out", self.0.sign_out())
    }
    fn shutdown(&self) {
        self.0.shutdown();
    }
    fn library(&self) -> StoreResult<Vec<StoreGame>> {
        coded("library", self.0.library())
    }
    fn sync(&self) -> StoreResult<()> {
        coded("sync", self.0.sync())
    }
    fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
        coded("plan_install", self.0.plan_install(request))
    }
    fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
        coded("job_worker", self.0.job_worker(action))
            .map(|worker| Arc::new(CodedWorker(worker)) as Arc<dyn JobWorker>)
    }
    fn partial_data(&self, busy: &BTreeSet<String>) -> StoreResult<Vec<PartialData>> {
        coded("partial_data", self.0.partial_data(busy))
    }
    fn discard_partial_data(
        &self,
        game: &str,
        stop: &dyn mygs_library::sweep::Stop,
    ) -> StoreResult<mygs_library::sweep::Swept> {
        coded(
            "discard_partial_data",
            self.0.discard_partial_data(game, stop),
        )
    }
    fn select_installation(&self, game: &str, installation: Option<&str>) -> StoreResult<()> {
        coded(
            "select_installation",
            self.0.select_installation(game, installation),
        )
    }
    fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
        let facts = coded("route_facts", self.0.route_facts(game, evidence));
        if let Ok(facts) = &facts {
            for route in &facts.routes {
                coded_blockers("route_facts", &route.blockers);
            }
        }
        facts
    }
    fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness> {
        let readiness = coded("readiness", self.0.readiness(request));
        if let Ok(readiness) = &readiness {
            for check in &readiness.checks {
                assert!(
                    codes::ALL.contains(&check.code.as_str()),
                    "readiness: {} is not a contract code",
                    check.code
                );
            }
        }
        readiness
    }
    fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
        coded("recipe", self.0.recipe(request))
    }
    fn prepare(&self, game: &str, step: &PrepareStep, stop: &dyn StopSignal) -> StoreResult<()> {
        coded("prepare", self.0.prepare(game, step, stop))
    }
    fn get_ready(&self, game: Option<&str>, stop: &dyn StopSignal) -> StoreResult<()> {
        coded("get_ready", self.0.get_ready(game, stop))
    }
    fn prepares(&self, game: &str) -> bool {
        self.0.prepares(game)
    }
    fn cloud(&self, game: &str, request: CloudRequest) -> StoreResult<CloudState> {
        coded("cloud", self.0.cloud(game, request))
    }
    fn confirms_uploads(&self) -> bool {
        self.0.confirms_uploads()
    }
    fn client_update(&self, game: &str) -> StoreResult<Option<JobProgress>> {
        coded("client_update", self.0.client_update(game))
    }
    fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description> {
        coded("extras", self.0.extras(game))
    }
    fn extra_action(
        &self,
        game: Option<&str>,
        action: &str,
        input: serde_json::Value,
    ) -> StoreResult<serde_json::Value> {
        coded("extra_action", self.0.extra_action(game, action, input))
    }
}

/// An in-memory store that implements every part of the contract except `Move`, which it
/// declares unsupported.
///
/// Games: `alpha` (not installed, Linux and Windows builds), `beta` (installed, build 1, with
/// a MyGS copy and a read-only client copy), `gamma` (update available).
/// Sign-in: a notice (version `1`) until accepted, then a choice of QR or password. Password
/// asks for a code (`000000`); QR is polled with `Continue`, then waits for a confirmation that
/// is polled with `Continue` again.
pub struct TestStore {
    state: Arc<Mutex<TestState>>,
}

struct TestGame {
    game: StoreGame,
    cloud: CloudState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Notice,
    Choose,
    Password,
    Code,
    Qr,
    Confirm,
}

struct TestState {
    account: Account,
    pending: Option<Pending>,
    notice_accepted: bool,
    games: Vec<TestGame>,
    syncs: u32,
}

const ROUTE_DIRECT: &str = "direct";
const ROUTE_CLIENT: &str = "client";
const TEST_CODE: &str = "000000";
const TEST_ROOT: &str = "/test-library";
const TEST_MOVED: &str = "/test-library-2";
pub const TEST_NOTICE_VERSION: &str = "1";

fn missing_game(game: &str) -> StoreError {
    StoreError::new(
        ErrorCategory::Internal,
        codes::GAME_UNKNOWN,
        "Game is not in this library",
    )
    .with_detail(format!("game {game}"))
}

fn not_installed() -> StoreError {
    StoreError::new(
        ErrorCategory::Storage,
        codes::NOT_INSTALLED,
        "Game is not installed",
    )
}

fn installation(game: &str, id: &str, owner: InstallOwner) -> Installation {
    Installation {
        id: id.into(),
        path: PathBuf::from(TEST_ROOT).join(id).join(game),
        owner,
        build: Some("1".into()),
    }
}

fn test_game(id: &str, title: &str, install: InstallState, platforms: Vec<Platform>) -> TestGame {
    let installed = install != InstallState::NotInstalled;
    let mut installations = vec![];
    if installed {
        installations.push(installation(id, "mygs", InstallOwner::Mygs));
    }
    TestGame {
        game: StoreGame {
            id: id.into(),
            title: title.into(),
            artwork: Artwork {
                cover: Some(format!("{TEST_ROOT}/art/{id}.png")),
                ..Artwork::default()
            },
            platform: platforms[0],
            platforms,
            install,
            owner: installed.then_some(InstallOwner::Mygs),
            size: Some(4096),
            update_size: (install == InstallState::UpdateAvailable).then_some(1024),
            build: installed.then(|| "1".into()),
            installations,
            selected_installation: None,
            cloud_saves: None,
            controllers: None,
            ids: vec![crate::Identity {
                scheme: "test-store".into(),
                value: id.into(),
            }],
        },
        cloud: CloudState::Synced { at: None },
    }
}

impl TestState {
    fn game(&mut self, id: &str) -> StoreResult<&mut TestGame> {
        self.games
            .iter_mut()
            .find(|g| g.game.id == id)
            .ok_or_else(|| missing_game(id))
    }

    fn connected(&self) -> StoreResult<()> {
        match self.account.state {
            AccountState::Connected => Ok(()),
            _ => Err(StoreError::new(
                ErrorCategory::Account,
                codes::SIGNIN_REQUIRED,
                "Sign in to continue",
            )),
        }
    }
}

fn lock(state: &Mutex<TestState>) -> std::sync::MutexGuard<'_, TestState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn installed(game: &mut StoreGame, platform: Platform) {
    game.install = InstallState::Installed;
    game.owner = Some(InstallOwner::Mygs);
    game.build = Some("1".into());
    game.platform = platform;
    if !game.installations.iter().any(|i| i.id == "mygs") {
        game.installations
            .push(installation(&game.id, "mygs", InstallOwner::Mygs));
    }
}

fn removed(game: &mut StoreGame) {
    game.install = InstallState::NotInstalled;
    game.owner = None;
    game.build = None;
    game.installations.retain(|i| i.id != "mygs");
    if game.selected_installation.as_deref() == Some("mygs") {
        game.selected_installation = None;
    }
}

impl TestStore {
    pub fn new() -> Self {
        let mut beta = test_game(
            "beta",
            "Beta",
            InstallState::Installed,
            vec![Platform::Linux],
        );
        beta.game.installations.push(installation(
            "beta",
            "client",
            InstallOwner::Client {
                name: "Test Client".into(),
                read_only: true,
            },
        ));
        Self {
            state: Arc::new(Mutex::new(TestState {
                account: Account::signed_out(),
                pending: None,
                notice_accepted: false,
                games: vec![
                    test_game(
                        "alpha",
                        "Alpha",
                        InstallState::NotInstalled,
                        vec![Platform::Linux, Platform::Windows],
                    ),
                    beta,
                    test_game(
                        "gamma",
                        "Gamma",
                        InstallState::UpdateAvailable,
                        vec![Platform::Windows],
                    ),
                ],
                syncs: 0,
            })),
        }
    }

    /// The password path: accept the notice, choose password, give the code.
    pub fn password_sign_in() -> Vec<SignInInput> {
        vec![
            SignInInput::Accept {
                version: TEST_NOTICE_VERSION.into(),
            },
            SignInInput::Choose {
                method: SignInMethod::Password,
            },
            SignInInput::Password {
                username: "owner".into(),
                password: Secret::new("test-password"),
            },
            SignInInput::Code {
                code: Secret::new(TEST_CODE),
            },
        ]
    }

    pub fn fixture() -> ContractFixture {
        ContractFixture {
            store: Box::new(Self::new()),
            sign_in: Self::password_sign_in(),
            installable: Some("alpha".into()),
            launchable: Some("beta".into()),
            location: PathBuf::from(TEST_ROOT),
            import_source: Some(PathBuf::from("/test-import/alpha")),
            move_to: Some(PathBuf::from(TEST_MOVED)),
        }
    }

    /// Moves the account to `state`, as an expired or offline session would.
    pub fn set_account(&self, state: AccountState) {
        lock(&self.state).account.state = state;
    }

    pub fn set_install(&self, game: &str, install: InstallState) {
        if let Ok(g) = lock(&self.state).game(game) {
            g.game.install = install;
        }
    }

    pub fn set_cloud(&self, game: &str, cloud: CloudState) {
        if let Ok(g) = lock(&self.state).game(game) {
            g.cloud = cloud;
        }
    }

    pub fn syncs(&self) -> u32 {
        lock(&self.state).syncs
    }

    fn routes(state: &TestState, game: &StoreGame, evidence: &[EvidenceRecord]) -> Vec<Route> {
        let mut direct_blockers = vec![];
        if !matches!(
            game.install,
            InstallState::Installed | InstallState::UpdateAvailable
        ) {
            direct_blockers.push(Blocker {
                code: codes::NOT_INSTALLED.into(),
                category: ErrorCategory::Storage,
                message: "Install the game first".into(),
            });
        }
        let mut client_blockers = direct_blockers.clone();
        if state.account.state != AccountState::Connected {
            client_blockers.push(Blocker {
                code: codes::SIGNIN_REQUIRED.into(),
                category: ErrorCategory::Account,
                message: "Sign in to use the client".into(),
            });
        }
        let build = game.build.as_deref();
        vec![
            Route {
                id: ROUTE_DIRECT.into(),
                label: "Direct".into(),
                blockers: direct_blockers,
                evidence: RouteEvidence::select(evidence, &game.id, build, ROUTE_DIRECT),
            },
            Route {
                id: ROUTE_CLIENT.into(),
                label: "Client".into(),
                blockers: client_blockers,
                evidence: RouteEvidence::select(evidence, &game.id, build, ROUTE_CLIENT),
            },
        ]
    }

    /// A Move of the MyGS copy: the paths are not on disk, so only the parts that can be
    /// checked without it, plus writability of a destination that does exist.
    fn check_move(game: &StoreGame, location: Option<&std::path::Path>) -> StoreResult<()> {
        let refused = |message: &str| {
            StoreError::new(ErrorCategory::Internal, codes::INVALID_REQUEST, message)
        };
        let current = game
            .installations
            .iter()
            .find(|i| i.id == "mygs")
            .map(|i| i.path.clone())
            .ok_or_else(not_installed)?;
        let location = location.ok_or_else(|| refused("Choose a folder"))?;
        if !location.is_absolute() || location.starts_with(&current) {
            return Err(refused("Choose a folder outside the game's folder"));
        }
        if location.exists() && !crate::install::writable(location) {
            return Err(refused("MyGS cannot write to that folder"));
        }
        Ok(())
    }

    fn choose_step() -> SignInStep {
        SignInStep::Choose {
            methods: vec![SignInMethod::Qr, SignInMethod::Password],
        }
    }
}

impl Default for TestStore {
    fn default() -> Self {
        Self::new()
    }
}

fn declared() -> Capabilities {
    Capabilities {
        supported: Capability::ALL.into_iter().collect(),
        cloud: CloudCapability::StoreCloud,
    }
}

fn known_route(route: &str) -> StoreResult<()> {
    if route == ROUTE_DIRECT || route == ROUTE_CLIENT {
        Ok(())
    } else {
        Err(StoreError::new(
            ErrorCategory::Internal,
            codes::ROUTE_UNKNOWN,
            "Launch route is unknown",
        ))
    }
}

fn platform_of(payload: &serde_json::Value) -> Platform {
    serde_json::from_value(payload["platform"].clone()).unwrap_or(Platform::Linux)
}

struct TestWorker {
    action: JobAction,
    state: Arc<Mutex<TestState>>,
}

const CHUNKS: u64 = 4;

impl TestWorker {
    fn download(
        &self,
        job: &JobInput,
        progress: &dyn ProgressSink,
        stop: &dyn StopSignal,
    ) -> StoreResult<JobOutcome> {
        let total = {
            let mut state = lock(&self.state);
            state.connected()?;
            let game = state.game(&job.game)?;
            if game.game.install == InstallState::Installed {
                return Err(StoreError::new(
                    ErrorCategory::Conflict,
                    codes::ALREADY_INSTALLED,
                    "Game is already installed",
                ));
            }
            game.game.install = InstallState::Installing;
            game.game.size.unwrap_or(CHUNKS)
        };
        let step = total / CHUNKS;
        let mut done = job.progress.done.unwrap_or(0).min(total);
        while done < total {
            if stop.stopped() {
                return Ok(JobOutcome::Stopped);
            }
            done = (done + step).min(total);
            progress.report(JobProgress {
                done: Some(done),
                total: Some(total),
                fraction: Some(done as f64 / total as f64),
                ..JobProgress::default()
            });
        }
        let mut state = lock(&self.state);
        installed(&mut state.game(&job.game)?.game, platform_of(&job.payload));
        Ok(JobOutcome::Completed(serde_json::json!({ "bytes": total })))
    }
}

impl JobWorker for TestWorker {
    fn run(
        &self,
        job: &JobInput,
        progress: &dyn ProgressSink,
        stop: &dyn StopSignal,
    ) -> StoreResult<JobOutcome> {
        if job.action != self.action {
            return Err(StoreError::new(
                ErrorCategory::Internal,
                codes::JOB_MISMATCH,
                "Job reached the wrong worker",
            ));
        }
        if job.cancelled {
            let mut state = lock(&self.state);
            let game = &mut state.game(&job.game)?.game;
            if !job.keep_data && game.install == InstallState::Installing {
                removed(game);
            }
            return Ok(JobOutcome::Completed(serde_json::Value::Null));
        }
        if self.action == JobAction::Download {
            return self.download(job, progress, stop);
        }
        if stop.stopped() {
            return Ok(JobOutcome::Stopped);
        }
        let mut state = lock(&self.state);
        let game = &mut state.game(&job.game)?.game;
        match (self.action, game.install) {
            (JobAction::Import, InstallState::NotInstalled) => {
                installed(game, platform_of(&job.payload))
            }
            (JobAction::Import, _) => {
                return Err(StoreError::new(
                    ErrorCategory::Conflict,
                    codes::ALREADY_INSTALLED,
                    "Game is already installed",
                ));
            }
            (_, InstallState::NotInstalled) => return Err(not_installed()),
            (JobAction::Verify, InstallState::Broken) => {
                return Err(StoreError::new(
                    ErrorCategory::Integrity,
                    codes::INTEGRITY,
                    "Files are damaged. Repair the game",
                ));
            }
            (JobAction::Verify, _) => {}
            (JobAction::Update | JobAction::Repair, _) => {
                game.install = InstallState::Installed;
                game.update_size = None;
            }
            (JobAction::Uninstall, _) => removed(game),
            (JobAction::Move, _) => {
                let location = job.payload["location"]
                    .as_str()
                    .map(PathBuf::from)
                    .ok_or_else(|| {
                        StoreError::new(
                            ErrorCategory::Internal,
                            codes::JOB_MISMATCH,
                            "The move has no destination",
                        )
                    })?;
                let id = game.id.clone();
                if let Some(copy) = game.installations.iter_mut().find(|i| i.id == "mygs") {
                    copy.path = location.join(id);
                }
            }
            (JobAction::Download, _) => {
                return Err(StoreError::new(
                    ErrorCategory::Internal,
                    codes::JOB_MISMATCH,
                    "Job reached the wrong worker",
                ));
            }
        }
        progress.report(JobProgress {
            fraction: Some(1.0),
            ..JobProgress::default()
        });
        Ok(JobOutcome::Completed(serde_json::Value::Null))
    }
}

impl Store for TestStore {
    fn identity(&self) -> StoreIdentity {
        StoreIdentity {
            id: StoreId::new("test").expect("valid id"),
            name: "Test Store".into(),
            icon: "store/test.svg".into(),
        }
    }

    fn capabilities(&self) -> Capabilities {
        declared()
    }

    fn account(&self) -> StoreResult<Account> {
        Ok(lock(&self.state).account.clone())
    }

    fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
        let mut state = lock(&self.state);
        let out_of_order = || {
            StoreError::new(
                ErrorCategory::Account,
                codes::SIGNIN_OUT_OF_ORDER,
                "Start signing in again",
            )
        };
        match (input, state.pending) {
            (SignInInput::Start, _) => {
                if state.notice_accepted {
                    state.pending = Some(Pending::Choose);
                    Ok(Self::choose_step())
                } else {
                    state.pending = Some(Pending::Notice);
                    Ok(SignInStep::Notice {
                        text: "Signing in stores a session on this host.".into(),
                        version: TEST_NOTICE_VERSION.into(),
                        link: None,
                    })
                }
            }
            (SignInInput::Cancel, _) => {
                state.pending = None;
                Ok(SignInStep::Done {
                    account: state.account.clone(),
                })
            }
            (SignInInput::Accept { version }, Some(Pending::Notice)) => {
                if version != TEST_NOTICE_VERSION {
                    return Err(StoreError::new(
                        ErrorCategory::Conflict,
                        codes::NOTICE_CHANGED,
                        "The notice changed. Read it again",
                    ));
                }
                state.notice_accepted = true;
                state.pending = Some(Pending::Choose);
                Ok(Self::choose_step())
            }
            // Choose also switches method at any later step of this sign-in.
            (
                SignInInput::Choose { method },
                Some(
                    Pending::Choose
                    | Pending::Password
                    | Pending::Code
                    | Pending::Qr
                    | Pending::Confirm,
                ),
            ) => match method {
                SignInMethod::Password => {
                    state.pending = Some(Pending::Password);
                    Ok(SignInStep::Password { username: None })
                }
                SignInMethod::Qr => {
                    state.pending = Some(Pending::Qr);
                    Ok(SignInStep::Qr {
                        payload: QrPayload("https://example.test/sign-in/qr".into()),
                        expires_at: None,
                        link: None,
                    })
                }
                SignInMethod::WebPage | SignInMethod::Browser | SignInMethod::BrowserCapture => {
                    Err(StoreError::new(
                        ErrorCategory::Account,
                        codes::METHOD_UNAVAILABLE,
                        "This sign-in method is not offered",
                    ))
                }
            },
            (SignInInput::Password { username, password }, Some(Pending::Password)) => {
                if username.is_empty() || password.expose().is_empty() {
                    return Err(StoreError::new(
                        ErrorCategory::Account,
                        codes::SIGNIN_REJECTED,
                        "Name or password is wrong",
                    ));
                }
                state.account.name = Some(username);
                state.pending = Some(Pending::Code);
                Ok(SignInStep::Code {
                    kind: CodeKind::Email,
                    hint: Some("o***@example.test".into()),
                    prompt: None,
                    label: None,
                    link: None,
                })
            }
            (SignInInput::Code { code }, Some(Pending::Code)) => {
                if code.expose() != TEST_CODE {
                    return Err(StoreError::new(
                        ErrorCategory::Account,
                        codes::SIGNIN_REJECTED,
                        "Code is wrong",
                    ));
                }
                state.pending = None;
                state.account.state = AccountState::Connected;
                Ok(SignInStep::Done {
                    account: state.account.clone(),
                })
            }
            (SignInInput::Continue, Some(Pending::Qr)) => {
                state.pending = Some(Pending::Confirm);
                Ok(SignInStep::Waiting {
                    message: "Approve sign-in in the app".into(),
                })
            }
            (SignInInput::Continue, Some(Pending::Confirm)) => {
                state.pending = None;
                state.account.state = AccountState::Connected;
                state.account.name = Some("owner".into());
                Ok(SignInStep::Done {
                    account: state.account.clone(),
                })
            }
            _ => Err(out_of_order()),
        }
    }

    fn sign_out(&self) -> StoreResult<()> {
        let mut state = lock(&self.state);
        state.pending = None;
        state.account = Account::signed_out();
        Ok(())
    }

    fn library(&self) -> StoreResult<Vec<StoreGame>> {
        Ok(lock(&self.state)
            .games
            .iter()
            .map(|g| g.game.clone())
            .collect())
    }

    fn sync(&self) -> StoreResult<()> {
        lock(&self.state).syncs += 1;
        Ok(())
    }

    fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
        declared().require(request.action.into())?;
        let mut state = lock(&self.state);
        let game = state.game(&request.game)?.game.clone();
        let platform = request.platform.unwrap_or(game.platforms[0]);
        if !game.platforms.contains(&platform) {
            return Err(StoreError::new(
                ErrorCategory::Conflict,
                codes::PLATFORM_UNAVAILABLE,
                "No build for this platform",
            ));
        }
        let installed = game.install != InstallState::NotInstalled;
        let bytes = match request.action {
            JobAction::Download | JobAction::Import if installed => {
                return Err(StoreError::new(
                    ErrorCategory::Conflict,
                    codes::ALREADY_INSTALLED,
                    "Game is already installed",
                ));
            }
            JobAction::Import if request.source.is_none() => {
                return Err(StoreError::new(
                    ErrorCategory::Storage,
                    codes::SOURCE_REQUIRED,
                    "Choose the folder to import",
                ));
            }
            JobAction::Download => game.size.unwrap_or(0),
            JobAction::Import => 0,
            _ if !installed => return Err(not_installed()),
            JobAction::Update => game.update_size.unwrap_or(0),
            JobAction::Move => {
                Self::check_move(&game, request.location.as_deref())?;
                0
            }
            _ => 0,
        };
        let path = request
            .location
            .clone()
            .unwrap_or_else(|| PathBuf::from(TEST_ROOT));
        let languages = if request.languages.is_empty() {
            vec!["en".into()]
        } else {
            request.languages.clone()
        };
        Ok(InstallPlan {
            game: game.id.clone(),
            action: request.action,
            title: Some(game.title.clone()),
            cover: game.artwork.cover.clone(),
            locations: vec![LocationNeed {
                path,
                bytes,
                free: None,
            }],
            download_bytes: (bytes > 0).then_some(bytes),
            languages,
            transfer: None,
            payload: serde_json::json!({ "game": game.id, "platform": platform, "source": request.source,
                "location": request.location }),
        })
    }

    fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
        declared().require(action.into())?;
        Ok(Arc::new(TestWorker {
            action,
            state: self.state.clone(),
        }))
    }

    fn partial_data(&self, busy: &BTreeSet<String>) -> StoreResult<Vec<PartialData>> {
        Ok(lock(&self.state)
            .games
            .iter()
            .filter(|game| {
                game.game.install == InstallState::Installing && !busy.contains(&game.game.id)
            })
            .map(|game| PartialData {
                game: game.game.id.clone(),
                bytes: 1,
                written: std::time::UNIX_EPOCH,
            })
            .collect())
    }
    fn discard_partial_data(
        &self,
        game: &str,
        _stop: &dyn mygs_library::sweep::Stop,
    ) -> StoreResult<mygs_library::sweep::Swept> {
        let mut swept = mygs_library::sweep::Swept::default();
        let mut state = lock(&self.state);
        if let Ok(game) = state.game(game)
            && game.game.install == InstallState::Installing
        {
            removed(&mut game.game);
            swept.removed = 1;
            swept.bytes = 1;
        }
        Ok(swept)
    }
    fn select_installation(&self, game: &str, installation: Option<&str>) -> StoreResult<()> {
        declared().require(Capability::Installations)?;
        let mut state = lock(&self.state);
        let found = &mut state.game(game)?.game;
        if let Some(id) = installation
            && !found.installations.iter().any(|i| i.id == id)
        {
            return Err(StoreError::new(
                ErrorCategory::Internal,
                codes::INSTALLATION_UNKNOWN,
                "Installation is unknown",
            ));
        }
        found.selected_installation = installation.map(str::to_owned);
        Ok(())
    }

    fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
        declared().require(Capability::Launch)?;
        let mut state = lock(&self.state);
        let found = state.game(game)?.game.clone();
        Ok(RouteFacts {
            game: found.id.clone(),
            build: found.build.clone(),
            routes: Self::routes(&state, &found, evidence),
            preferred: Some(ROUTE_DIRECT.into()),
        })
    }

    fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness> {
        declared().require(Capability::Launch)?;
        known_route(&request.route)?;
        let mut state = lock(&self.state);
        let found = state.game(&request.game)?.game.clone();
        let routes = Self::routes(&state, &found, &[]);
        let chosen = routes
            .iter()
            .find(|r| r.id == request.route)
            .expect("known route");
        let mut checks = vec![ReadinessCheck {
            code: codes::NOT_INSTALLED.into(),
            passed: matches!(
                found.install,
                InstallState::Installed | InstallState::UpdateAvailable
            ),
            message: "Installed".into(),
        }];
        checks.extend(
            chosen
                .blockers
                .iter()
                .filter(|b| b.code != codes::NOT_INSTALLED)
                .map(|b| ReadinessCheck {
                    code: b.code.clone(),
                    passed: false,
                    message: b.message.clone(),
                }),
        );
        Ok(Readiness {
            route: request.route.clone(),
            checks,
            pending: vec![],
        })
    }

    fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
        declared().require(Capability::Launch)?;
        let mut state = lock(&self.state);
        let found = state.game(&request.game)?.game.clone();
        known_route(&request.route)?;
        if !matches!(
            found.install,
            InstallState::Installed | InstallState::UpdateAvailable
        ) {
            return Err(not_installed());
        }
        let copy = found
            .selected_installation
            .as_deref()
            .and_then(|id| found.installations.iter().find(|i| i.id == id))
            .or(found.installations.first())
            .ok_or_else(not_installed)?;
        let dir = copy.path.clone();
        let mut arguments: Vec<String> = vec![];
        if request.route == ROUTE_CLIENT {
            arguments.push("--via-client".into());
        }
        if request.offline {
            arguments.push("--offline".into());
        }
        Ok(LaunchRecipe {
            route: request.route.clone(),
            executable: dir.join("game"),
            arguments: LaunchArguments::from(arguments),
            environment: [("TEST_STORE_GAME".to_string(), found.id.clone())].into(),
            working_directory: Some(dir.clone()),
            compatibility_tool: None,
            progress_location: Some(dir.join("saves")),
            prepare: vec![],
            played_offline: request.offline,
            prefix: None,
        })
    }

    fn cloud(&self, game: &str, request: CloudRequest) -> StoreResult<CloudState> {
        let mut state = lock(&self.state);
        let found = state.game(game)?;
        match (request, &found.cloud) {
            (CloudRequest::Resolve(_), _) => {
                found.cloud = CloudState::Synced { at: Some(2) };
                Ok(found.cloud.clone())
            }
            (CloudRequest::State, cloud) | (_, cloud @ CloudState::Conflict { .. }) => {
                Ok(cloud.clone())
            }
            (CloudRequest::DownloadBeforeLaunch | CloudRequest::UploadAfterExit, _) => {
                found.cloud = CloudState::Synced { at: Some(1) };
                Ok(found.cloud.clone())
            }
        }
    }

    fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description> {
        use crate::page::{button, item, section};
        use mygs_page::{Description, Kind, Scope, Surface, Tab};
        let mut region = item(
            "test.region",
            "Region",
            Kind::Choice {
                options: ["auto", "near"]
                    .into_iter()
                    .map(|name| mygs_page::Choice {
                        value: name.into(),
                        label: name.into(),
                        ..Default::default()
                    })
                    .collect(),
                presentation: None,
            },
        );
        region.scope = Some(Scope::Machine);
        region.default = "auto".into();
        Ok(Description {
            sections: vec![section(
                "test.settings",
                Surface::Panel,
                game.map(|_| Tab::Source),
                Some("Settings"),
                vec![region, button("clear_cache", "Clear cache", None, false)],
            )],
            ..Description::default()
        })
    }

    fn extra_action(
        &self,
        _game: Option<&str>,
        action: &str,
        _input: serde_json::Value,
    ) -> StoreResult<serde_json::Value> {
        match action {
            "clear_cache" => Ok(serde_json::json!({ "cleared": true })),
            _ => Err(StoreError::new(
                ErrorCategory::Unsupported,
                codes::ACTION_UNKNOWN,
                "This store has no such action",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records each `Store` method it is called through; every answer is a valid error.
    #[derive(Default)]
    struct Probe(Mutex<Vec<&'static str>>);

    impl Probe {
        fn called<T>(&self, method: &'static str) -> StoreResult<T> {
            self.0.lock().unwrap().push(method);
            Err(StoreError::unsupported(Capability::Launch))
        }
    }

    impl Store for Probe {
        fn identity(&self) -> StoreIdentity {
            self.0.lock().unwrap().push("identity");
            TestStore::new().identity()
        }
        fn capabilities(&self) -> Capabilities {
            self.0.lock().unwrap().push("capabilities");
            Capabilities::default()
        }
        fn account(&self) -> StoreResult<Account> {
            self.called("account")
        }
        fn sign_in_step(&self, _: SignInInput) -> StoreResult<SignInStep> {
            self.called("sign_in_step")
        }
        fn sign_out(&self) -> StoreResult<()> {
            self.called("sign_out")
        }
        fn shutdown(&self) {
            self.0.lock().unwrap().push("shutdown");
        }
        fn library(&self) -> StoreResult<Vec<StoreGame>> {
            self.called("library")
        }
        fn sync(&self) -> StoreResult<()> {
            self.called("sync")
        }
        fn plan_install(&self, _: &InstallRequest) -> StoreResult<InstallPlan> {
            self.called("plan_install")
        }
        fn job_worker(&self, _: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
            self.called("job_worker")
        }
        fn partial_data(&self, _: &BTreeSet<String>) -> StoreResult<Vec<PartialData>> {
            self.called("partial_data")
        }
        fn discard_partial_data(
            &self,
            _: &str,
            _: &dyn mygs_library::sweep::Stop,
        ) -> StoreResult<mygs_library::sweep::Swept> {
            self.called("discard_partial_data")
        }
        fn select_installation(&self, _: &str, _: Option<&str>) -> StoreResult<()> {
            self.called("select_installation")
        }
        fn route_facts(&self, _: &str, _: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
            self.called("route_facts")
        }
        fn readiness(&self, _: &LaunchRequest) -> StoreResult<Readiness> {
            self.called("readiness")
        }
        fn recipe(&self, _: &LaunchRequest) -> StoreResult<LaunchRecipe> {
            self.called("recipe")
        }
        fn prepare(&self, _: &str, _: &PrepareStep, _: &dyn StopSignal) -> StoreResult<()> {
            self.called("prepare")
        }
        fn get_ready(&self, _: Option<&str>, _: &dyn StopSignal) -> StoreResult<()> {
            self.called("get_ready")
        }
        fn prepares(&self, _: &str) -> bool {
            let _: StoreResult<()> = self.called("prepares");
            false
        }
        fn client_update(&self, _: &str) -> StoreResult<Option<JobProgress>> {
            self.called("client_update")
        }
        fn cloud(&self, _: &str, _: CloudRequest) -> StoreResult<CloudState> {
            self.called("cloud")
        }
        fn confirms_uploads(&self) -> bool {
            let _: StoreResult<()> = self.called("confirms_uploads");
            false
        }
        fn extras(&self, _: Option<&str>) -> StoreResult<mygs_page::Description> {
            self.called("extras")
        }
        fn extra_action(
            &self,
            _: Option<&str>,
            _: &str,
            _: serde_json::Value,
        ) -> StoreResult<serde_json::Value> {
            self.called("extra_action")
        }
    }

    /// The methods of `trait Store`, read from its source, in order.
    fn trait_methods() -> Vec<String> {
        let source = include_str!("lib.rs");
        let body = source
            .split_once("pub trait Store: Send + Sync {")
            .and_then(|(_, rest)| rest.split_once("\n}\n"))
            .expect("trait Store")
            .0;
        body.lines()
            .filter_map(|line| line.trim_start().strip_prefix("fn "))
            .map(|rest| rest.split(['(', '<']).next().unwrap().to_owned())
            .collect()
    }

    /// `Coded` must forward every `Store` method: a method it leaves to the trait default
    /// would skip the store under test and its code check.
    #[test]
    fn coded_forwards_every_store_method() {
        let probe = Arc::new(Probe::default());
        let coded = Coded(Box::new(ArcStore(probe.clone())));
        let request = LaunchRequest {
            game: "g".into(),
            route: "r".into(),
            offline: false,
            runtime_retry: None,
        };
        let step = PrepareStep {
            label: "step".into(),
            payload: serde_json::Value::Null,
        };
        coded.identity();
        coded.capabilities();
        let _ = coded.account();
        let _ = coded.sign_in_step(SignInInput::Start);
        let _ = coded.sign_out();
        coded.shutdown();
        let _ = coded.library();
        let _ = coded.sync();
        let _ = coded.plan_install(&InstallRequest {
            game: "g".into(),
            action: JobAction::Download,
            location: None,
            languages: vec![],
            platform: None,
            source: None,
        });
        let _ = coded.job_worker(JobAction::Download);
        let _ = coded.partial_data(&BTreeSet::new());
        let _ = coded.discard_partial_data("g", &NeverStop);
        let _ = coded.select_installation("g", None);
        let _ = coded.route_facts("g", &[]);
        let _ = coded.readiness(&request);
        let _ = coded.recipe(&request);
        let _ = coded.prepare("g", &step, &StopSwitch::default());
        let _ = coded.get_ready(None, &StopSwitch::default());
        coded.prepares("g");
        let _ = coded.client_update("g");
        let _ = coded.cloud("g", CloudRequest::State);
        coded.confirms_uploads();
        let _ = coded.extras(None);
        let _ = coded.extra_action(None, "a", serde_json::Value::Null);
        let called: Vec<String> = probe
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|m| m.to_string())
            .collect();
        assert_eq!(called, trait_methods());
    }

    /// Lets the probe stay inspectable after `Coded` takes the box.
    struct ArcStore(Arc<Probe>);

    impl Store for ArcStore {
        fn identity(&self) -> StoreIdentity {
            self.0.identity()
        }
        fn capabilities(&self) -> Capabilities {
            self.0.capabilities()
        }
        fn account(&self) -> StoreResult<Account> {
            self.0.account()
        }
        fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
            self.0.sign_in_step(input)
        }
        fn sign_out(&self) -> StoreResult<()> {
            self.0.sign_out()
        }
        fn shutdown(&self) {
            self.0.shutdown();
        }
        fn library(&self) -> StoreResult<Vec<StoreGame>> {
            self.0.library()
        }
        fn sync(&self) -> StoreResult<()> {
            self.0.sync()
        }
        fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
            self.0.plan_install(request)
        }
        fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
            self.0.job_worker(action)
        }
        fn partial_data(&self, busy: &BTreeSet<String>) -> StoreResult<Vec<PartialData>> {
            self.0.partial_data(busy)
        }
        fn discard_partial_data(
            &self,
            game: &str,
            stop: &dyn mygs_library::sweep::Stop,
        ) -> StoreResult<mygs_library::sweep::Swept> {
            self.0.discard_partial_data(game, stop)
        }
        fn select_installation(&self, game: &str, installation: Option<&str>) -> StoreResult<()> {
            self.0.select_installation(game, installation)
        }
        fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
            self.0.route_facts(game, evidence)
        }
        fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness> {
            self.0.readiness(request)
        }
        fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
            self.0.recipe(request)
        }
        fn prepare(
            &self,
            game: &str,
            step: &PrepareStep,
            stop: &dyn StopSignal,
        ) -> StoreResult<()> {
            self.0.prepare(game, step, stop)
        }
        fn get_ready(&self, game: Option<&str>, stop: &dyn StopSignal) -> StoreResult<()> {
            self.0.get_ready(game, stop)
        }
        fn prepares(&self, game: &str) -> bool {
            self.0.prepares(game)
        }
        fn client_update(&self, game: &str) -> StoreResult<Option<JobProgress>> {
            self.0.client_update(game)
        }
        fn cloud(&self, game: &str, request: CloudRequest) -> StoreResult<CloudState> {
            self.0.cloud(game, request)
        }
        fn confirms_uploads(&self) -> bool {
            self.0.confirms_uploads()
        }
        fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description> {
            self.0.extras(game)
        }
        fn extra_action(
            &self,
            game: Option<&str>,
            action: &str,
            input: serde_json::Value,
        ) -> StoreResult<serde_json::Value> {
            self.0.extra_action(game, action, input)
        }
    }
}
