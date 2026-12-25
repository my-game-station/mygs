use super::super::extension_environments::proton_fixture;
use super::super::launch::{CheckTarget, LaunchTarget, check};
use super::super::{LibraryInputs, STORE_LAUNCH_UNAVAILABLE};
use super::*;
use crate::CaptureMethod;
use crate::feature::TrustedClient;
use crate::host_daemon::store_registry::HostPolicy;
use mygs_extension::supervisor::Timeouts;
use mygs_store_contract::testing::TestStore;
use mygs_store_contract::{
    Account, Capabilities, CloudRequest, CloudState, EvidenceRecord, InstallPlan, InstallRequest,
    JobAction, JobWorker, PrepareStep, Readiness, ReadinessCheck, RouteFacts, SignInInput,
    SignInStep, StoreGame, StoreIdentity, StoreResult,
};
use std::path::Path;
use std::sync::Mutex;

const SOURCE: &str = "testsource";
const SECRET: &str = "-AUTH_PASSWORD=fixture-secret-value";
const LIMIT: Duration = Duration::from_secs(60);

/// How the fixture store differs from the contract's test store.
#[derive(Default)]
struct Options {
    no_launch: bool,
    failing_check: Option<&'static str>,
    /// The prepare step runs until it is stopped.
    blocking: bool,
    /// The recipe runs this Windows program through a compatibility tool.
    windows: Option<PathBuf>,
    /// The recipe names this environment root (`LaunchRecipe::prefix`).
    prefix: Option<PathBuf>,
}

/// The contract's test store, with a secret argument and a prepare step in its recipe.
struct Fixture {
    inner: TestStore,
    options: Options,
    prepared: Arc<Mutex<Vec<String>>>,
}

impl Store for Fixture {
    fn identity(&self) -> StoreIdentity {
        self.inner.identity()
    }
    fn capabilities(&self) -> Capabilities {
        let mut capabilities = self.inner.capabilities();
        if self.options.no_launch {
            capabilities.supported.remove(&Capability::Launch);
        }
        capabilities
    }
    fn account(&self) -> StoreResult<Account> {
        self.inner.account()
    }
    fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
        self.inner.sign_in_step(input)
    }
    fn sign_out(&self) -> StoreResult<()> {
        self.inner.sign_out()
    }
    fn library(&self) -> StoreResult<Vec<StoreGame>> {
        self.inner.library()
    }
    fn sync(&self) -> StoreResult<()> {
        self.inner.sync()
    }
    fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
        self.inner.plan_install(request)
    }
    fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
        self.inner.job_worker(action)
    }
    fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
        self.inner.route_facts(game, evidence)
    }
    fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness> {
        let mut readiness = self.inner.readiness(request)?;
        if let Some(code) = self.options.failing_check {
            readiness.checks.push(ReadinessCheck {
                code: code.into(),
                passed: false,
                message: "Sign in to play".into(),
            });
        }
        Ok(readiness)
    }
    fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
        let mut recipe = self.inner.recipe(request)?;
        recipe.arguments.push("--fixture");
        recipe.arguments.push_secret(SECRET);
        recipe.prepare.push(PrepareStep {
            label: "Fixture runtime".into(),
            payload: serde_json::json!({"step": 1}),
        });
        if let Some(exe) = &self.options.windows {
            recipe.executable = exe.clone();
            recipe.working_directory = exe.parent().map(Path::to_path_buf);
            recipe.compatibility_tool = Some("proton".into());
        }
        recipe.prefix.clone_from(&self.options.prefix);
        Ok(recipe)
    }
    fn prepare(&self, game: &str, step: &PrepareStep, stop: &dyn StopSignal) -> StoreResult<()> {
        let record = |what: &str| {
            self.prepared
                .lock()
                .unwrap()
                .push(format!("{game}:{}{what}", step.label))
        };
        if !self.options.blocking {
            record("");
            return Ok(());
        }
        // Bounded, so a stop that never comes fails the test instead of hanging it.
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(20) {
            if stop.stopped() {
                record(":stopped");
                return Err(StoreError::new(
                    ErrorCategory::Cancelled,
                    codes::CANCELLED,
                    "Stopped",
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        record(":never stopped");
        Ok(())
    }
    fn cloud(&self, game: &str, request: CloudRequest) -> StoreResult<CloudState> {
        self.inner.cloud(game, request)
    }
    fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description> {
        self.inner.extras(game)
    }
    fn extra_action(
        &self,
        game: Option<&str>,
        action: &str,
        input: serde_json::Value,
    ) -> StoreResult<serde_json::Value> {
        self.inner.extra_action(game, action, input)
    }
}

struct Library {
    library: HostLibrary,
    stores: Arc<StoreRegistry>,
    prepared: Arc<Mutex<Vec<String>>>,
    temp: tempfile::TempDir,
}

impl Library {
    /// Compatibility settings and environments inside the test's folder.
    fn compat(&self) -> Compat {
        let config = self.temp.path().join("config");
        Compat {
            environments: mygs_runners::EnvironmentStore::new(
                config.clone(),
                self.temp.path().join("env-data"),
            ),
            config,
        }
    }

    async fn store_game(&self, game: &str, compat: Compat, limit: Duration) -> Result<Game> {
        store_game(
            self.stores.clone(),
            store_id(),
            entry(&self.library, game),
            None,
            compat,
            limit,
        )
        .await
        .map(|(game, _)| game)
    }

    fn prepared(&self) -> Vec<String> {
        self.prepared.lock().unwrap().clone()
    }
}

/// A library whose only store game source is the fixture store, registered as a built-in
/// store with a contract catalogue (not `legacy_catalogue`).
async fn library(options: Options) -> Library {
    library_in(tempfile::tempdir().unwrap(), options).await
}

async fn library_in(temp: tempfile::TempDir, options: Options) -> Library {
    let none = temp.path().join("none");
    // An empty Steam root keeps the scan off this machine's real Steam libraries.
    let ini = temp.path().join("kyty.ini");
    std::fs::write(
        &ini,
        format!("[Launcher]\nsteam_roots={}\n", none.display()),
    )
    .unwrap();
    let prepared = Arc::new(Mutex::new(Vec::new()));
    let stores = Arc::new(StoreRegistry::new());
    stores.register_store(
        Box::new(Fixture {
            inner: TestStore::new(),
            options,
            prepared: prepared.clone(),
        }),
        HostPolicy {
            library_source: Some(SOURCE.into()),
            ..HostPolicy::default()
        },
    );
    let mut library = HostLibrary::new(
        LibraryInputs {
            launcher_ini: ini,
            local_games: none.join("local.json"),
            extensions: none.join("extensions"),
            data_home: temp.path().join("data"),
        },
        Timeouts::default(),
    );
    library.set_store_catalogue(Arc::new({
        let stores = stores.clone();
        move || stores.catalogue()
    }));
    library.set_store_registry(stores.clone());
    library.reload().await;
    Library {
        library,
        stores,
        prepared,
        temp,
    }
}

fn id(game: &str) -> String {
    crate::host_library::sha256_hex(&format!("{SOURCE}:{game}"))
}

fn entry(library: &HostLibrary, game: &str) -> Entry {
    library
        .entries
        .iter()
        .find(|e| e.game_id == id(game))
        .cloned()
        .unwrap()
}

fn store_id() -> StoreId {
    StoreId::new("test").unwrap()
}

fn cancelled(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<StoreError>()
        .is_some_and(|e| e.code == codes::CANCELLED && e.category == ErrorCategory::Cancelled)
}

#[tokio::test]
async fn a_built_in_store_that_declares_launch_is_ready_in_the_library() {
    let f = library(Options::default()).await;
    let beta = entry(&f.library, "beta").game;
    assert!(beta.launch_ready);
    assert_eq!(beta.readiness_reason, "");
    let alpha = entry(&f.library, "alpha").game;
    assert!(!alpha.launch_ready);
    assert_eq!(alpha.readiness_reason, "not-installed");

    // A store without launch still cannot be played from MyGS.
    let f = library(Options {
        no_launch: true,
        ..Options::default()
    })
    .await;
    let beta = entry(&f.library, "beta").game;
    assert!(!beta.launch_ready);
    assert_eq!(beta.readiness_reason, STORE_LAUNCH_UNAVAILABLE);
    assert!(matches!(
        f.library.check_target(&id("beta")),
        CheckTarget::Plain(_)
    ));
}

#[tokio::test]
async fn the_early_check_reads_the_store_readiness() {
    let f = library(Options::default()).await;
    let target = f.library.check_target(&id("beta"));
    assert!(matches!(target, CheckTarget::Store { .. }));
    let checked = tokio::task::spawn_blocking(move || check(target))
        .await
        .unwrap();
    assert_eq!(checked.route, Some("local"));
    assert_eq!(checked.plan, Some(crate::launch_progress::Plan::Plain));
    assert!(checked.blockers.is_empty());
    // The check never builds a recipe, so nothing was prepared.
    assert!(f.prepared().is_empty());

    let f = library(Options {
        failing_check: Some(codes::SIGNIN_REQUIRED),
        ..Options::default()
    })
    .await;
    let target = f.library.check_target(&id("beta"));
    let checked = tokio::task::spawn_blocking(move || check(target))
        .await
        .unwrap();
    assert_eq!(checked.blockers, vec![codes::SIGNIN_REQUIRED.to_owned()]);
    assert_eq!(checked.route, None);
}

#[tokio::test]
async fn a_recipe_becomes_the_launch_after_its_prepare_steps() {
    let f = library(Options::default()).await;
    let client = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: "0f0e0d0c-0b0a-4908-8706-050403020100".into(),
        name: "Owner".into(),
    };
    let beta = id("beta");
    let request = crate::resolver::LaunchRequest {
        client: &client,
        game_id: &beta,
        target: None,
        local: true,
        capture: CaptureMethod::Streamscope,
        launch_action: None,
        runtime_runner_id: None,
    };
    let Ok(LaunchTarget::Store { store, .. }) = f.library.launch_target(&request) else {
        panic!("a built-in store's game resolves through the contract");
    };
    assert_eq!(store, store_id());
    // A launch action names one of the store's routes; any other is refused at launch.
    assert!(matches!(
        f.library.launch_target(&crate::resolver::LaunchRequest {
            launch_action: Some("standalone"),
            ..request
        }),
        Ok(LaunchTarget::Store { .. })
    ));
    let stores = f.stores.clone();
    let routes = tokio::task::spawn_blocking(move || {
        let stop = PrepareStop::within(LIMIT);
        let route = |action| launch_recipe(&stores, &store_id(), "beta", action, &stop);
        (
            route(Some("direct")).map(|r| r.route),
            route(Some("standalone")),
        )
    })
    .await
    .unwrap();
    assert_eq!(routes.0.unwrap(), "direct");
    let refused = routes.1.unwrap_err();
    assert_eq!(
        refused
            .downcast_ref::<StoreError>()
            .map(|e| e.code.as_str()),
        Some(codes::INVALID_LAUNCH_ACTION)
    );

    let game = f.store_game("beta", f.compat(), LIMIT).await.unwrap();
    let install = Path::new("/test-library/mygs/beta");
    assert_eq!(game.id, beta);
    assert_eq!(game.name, "Beta");
    assert_eq!(game.executable, install.join("game"));
    assert_eq!(game.cwd.as_deref(), Some(install));
    assert_eq!(game.args, ["--fixture", SECRET]);
    assert_eq!(game.env["TEST_STORE_GAME"], "beta");
    assert_eq!(game.process_visibility, ProcessVisibility::Private);
    // Once for the `direct` action above, once for this launch.
    assert_eq!(f.prepared(), ["beta:Fixture runtime"; 2]);
}

/// GOG and Amazon games are mostly Windows games: a recipe that asks for a compatibility tool
/// runs through the tool the normal rules pick, in an environment MyGS made for the game.
#[tokio::test]
async fn a_recipe_with_a_compatibility_tool_runs_through_it() {
    let temp = tempfile::tempdir().unwrap();
    let (config, environments, exe, umu) = proton_fixture(temp.path());
    let f = library_in(
        temp,
        Options {
            windows: Some(exe.clone()),
            ..Options::default()
        },
    )
    .await;
    let compat = Compat {
        config: config.clone(),
        environments,
    };
    let game = f.store_game("beta", compat, LIMIT).await.unwrap();
    let beta = id("beta");
    assert_eq!(game.executable, umu);
    assert_eq!(
        game.args,
        [exe.to_string_lossy().as_ref(), "--fixture", SECRET]
    );
    assert_eq!(game.cwd.as_deref(), exe.parent());
    assert_eq!(game.env["GAMEID"], "umu-default");
    assert_eq!(game.env["TEST_STORE_GAME"], "beta");
    let environment = format!("game-{}", &beta[..16]);
    assert_eq!(game.env["MYGS_ENVIRONMENT_ID"], environment);
    assert_eq!(
        mygs_runners::game_settings(&config, &beta)
            .unwrap()
            .environment_id,
        Some(environment)
    );
    assert_eq!(f.prepared(), ["beta:Fixture runtime"]);
}

/// A recipe naming a store's shared prefix does not put the game there: every game gets its
/// own Windows setup.
#[tokio::test]
async fn a_recipe_naming_a_shared_environment_still_gets_its_own() {
    let temp = tempfile::tempdir().unwrap();
    let (config, environments, exe, _) = proton_fixture(temp.path());
    let shared = "ext-teststore-connect";
    let root = environments
        .ensure_shared(shared, "teststore")
        .unwrap()
        .profile
        .prefix;
    let f = library_in(
        temp,
        Options {
            windows: Some(exe.clone()),
            prefix: Some(root.clone()),
            ..Options::default()
        },
    )
    .await;
    let compat = || Compat {
        config: config.clone(),
        environments: environments.clone(),
    };
    let game = f.store_game("beta", compat(), LIMIT).await.unwrap();
    let own = mygs_runners::game_settings(&config, &id("beta"))
        .unwrap()
        .environment_id
        .unwrap();
    assert_eq!(game.env["MYGS_ENVIRONMENT_ID"], own);
    assert_ne!(own, shared);
}

/// A game the old GOG extension ran has an environment bound to an older Proton: the launch
/// prepares it for the current tool (snapshot, then rebind) instead of refusing.
#[tokio::test]
async fn an_environment_bound_to_an_older_tool_is_prepared_then_launches() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let (config, environments, exe, umu) = proton_fixture(temp.path());
    let old = temp.path().join("Proton-9-old/proton");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, "fixture").unwrap();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o700)).unwrap();
    let old = mygs_runners::Runner {
        name: "Proton 9".into(),
        path: old,
        kind: mygs_runners::RunnerKind::Proton,
        family: "proton".into(),
        version: "9".into(),
        managed: false,
        id: None,
    };
    let beta = id("beta");
    let environment = format!("game-{}", &beta[..16]);
    environments
        .create(&environment, mygs_runners::WindowsArch::Win64)
        .unwrap();
    environments.bind_for_launch(&environment, &old).unwrap();
    // The prefix was used: a populated prefix is what the old tool left behind.
    let prefix = environments.record(&environment).unwrap().profile.prefix;
    std::fs::write(prefix.join("user.reg"), "fixture").unwrap();
    let f = library_in(
        temp,
        Options {
            windows: Some(exe.clone()),
            ..Options::default()
        },
    )
    .await;
    let compat = Compat {
        config: config.clone(),
        environments: environments.clone(),
    };
    let game = f.store_game("beta", compat, LIMIT).await.unwrap();
    assert_eq!(game.executable, umu);
    assert_eq!(game.env["MYGS_ENVIRONMENT_ID"], environment);
    let record = environments.record(&environment).unwrap();
    assert_ne!(
        record.runner_binding.unwrap().path,
        old.path,
        "the environment follows the current tool"
    );
    assert!(record.lease.is_none());
    assert!(record.prepared_migration.is_some(), "a snapshot was kept");
}

#[tokio::test]
async fn a_failed_readiness_check_is_refused_with_its_code() {
    let f = library(Options {
        failing_check: Some(codes::SIGNIN_REQUIRED),
        ..Options::default()
    })
    .await;
    let error = f.store_game("beta", f.compat(), LIMIT).await.unwrap_err();
    let refused = error.downcast_ref::<StoreError>().expect("typed refusal");
    assert_eq!(refused.code, codes::SIGNIN_REQUIRED);
    assert_eq!(refused.category, ErrorCategory::Account);
    // Nothing is prepared for a launch that is refused.
    assert!(f.prepared().is_empty());
}

#[tokio::test]
async fn a_stopped_launch_stops_its_prepare_step() {
    let f = library(Options {
        blocking: true,
        ..Options::default()
    })
    .await;
    // The launch is stopped: its resolve is dropped while the step runs.
    let run = f.store_game("beta", f.compat(), LIMIT);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), run)
            .await
            .is_err()
    );
    let started = Instant::now();
    while f.prepared().is_empty() && started.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(f.prepared(), ["beta:Fixture runtime:stopped"]);
}

#[tokio::test]
async fn a_prepare_step_past_the_time_limit_is_refused_as_cancelled() {
    let f = library(Options {
        blocking: true,
        ..Options::default()
    })
    .await;
    let error = f
        .store_game("beta", f.compat(), Duration::from_millis(200))
        .await
        .unwrap_err();
    assert!(cancelled(&error), "{error:#}");
    assert_eq!(f.prepared(), ["beta:Fixture runtime:stopped"]);
}

#[tokio::test]
async fn secret_arguments_stay_out_of_the_log_line() {
    let f = library(Options::default()).await;
    let stores = f.stores.clone();
    let recipe = tokio::task::spawn_blocking(move || {
        launch_recipe(
            &stores,
            &store_id(),
            "beta",
            None,
            &PrepareStop::within(LIMIT),
        )
    })
    .await
    .unwrap()
    .unwrap();
    let line = resolve_line(&store_id(), &recipe);
    assert_eq!(
        line,
        "store=test route=direct arguments=2 compatibility_tool=false prepare=1"
    );
    for logged in [line, format!("{recipe:?}")] {
        assert!(!logged.contains("fixture-secret-value"), "{logged}");
    }
    // The game itself still receives it.
    assert!(recipe.arguments.command_line().contains(&SECRET.to_owned()));
}
