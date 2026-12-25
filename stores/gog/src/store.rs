//! `GogStore`: the contract methods. The adapter's `account.*`, `store.*` and `launch.plan`
//! map one to one; `job.plan`, its `--job` worker and `job.finished` became `job_worker`.
use crate::files;
use crate::gog::{Owned, Web, error, login_url};
use crate::gogdl::{self, AuthRun, Deadline};
use crate::library::{Record, platforms, word};
use crate::vault::Vault;
use crate::worker::Worker;
use mygs_store_contract::*;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The one launch route.
pub const ROUTE: &str = "default";

/// What the host passes in: the data folder (`<config>/mygs/gog` in production) and the
/// pinned gogdl (`MYGS_GOGDL_BINARY`).
#[derive(Debug, Clone)]
pub struct GogConfig {
    pub data_dir: PathBuf,
    pub gogdl: PathBuf,
}

pub(crate) struct Gog {
    pub data: PathBuf,
    pub gogdl: PathBuf,
    pub vault: Arc<dyn Vault>,
    pub web: Arc<dyn Web>,
    /// The token in memory (access and refresh); never written to a file.
    pub session: Mutex<Option<Value>>,
    /// The last vault call failed.
    pub locked: AtomicBool,
    /// The sign-in page was shown and its finish address is awaited.
    pub asked: Mutex<bool>,
    /// One `installed.json` edit at a time.
    pub installs: Mutex<()>,
}

/// GOG as a `Store`.
pub struct GogStore(pub(crate) Arc<Gog>);

fn capabilities() -> Capabilities {
    Capabilities {
        supported: [
            Capability::Account,
            Capability::Download,
            Capability::Update,
            Capability::Verify,
            Capability::Repair,
            Capability::Move,
            Capability::Uninstall,
            Capability::Import,
            Capability::Launch,
        ]
        .into(),
        cloud: CloudCapability::None,
    }
}

fn identity() -> StoreIdentity {
    StoreIdentity {
        id: StoreId::new("gog").expect("valid store id"),
        name: "GOG".into(),
        icon: "/sources/gog.svg".into(),
    }
}

impl GogStore {
    /// The identity and capabilities, known before the store is built.
    pub fn declared() -> (StoreIdentity, Capabilities) {
        (identity(), capabilities())
    }

    pub fn new(config: GogConfig, vault: Arc<dyn Vault>, web: Arc<dyn Web>) -> Self {
        gogdl::remove_stale_runs(&config.data_dir);
        Self(Arc::new(Gog {
            data: config.data_dir,
            gogdl: config.gogdl,
            vault,
            web,
            session: Mutex::default(),
            locked: AtomicBool::new(false),
            asked: Mutex::default(),
            installs: Mutex::default(),
        }))
    }

    /// The store of a running host: the Secret Service and curl.
    pub fn production(config: GogConfig) -> Self {
        Self::new(
            config,
            Arc::new(crate::SecretService),
            Arc::new(crate::Curl::default()),
        )
    }

    fn web_page() -> SignInStep {
        SignInStep::WebPage {
            url: login_url(),
            finish_prefix: crate::FINISH_PREFIX.into(),
            navigation: WebNavigation {
                allowed_origins: [
                    "https://auth.gog.com",
                    "https://login.gog.com",
                    "https://embed.gog.com",
                    "https://www.gog.com",
                ]
                .map(str::to_owned)
                .into(),
                public_https: true,
                // GOG's Google, Steam, Discord and Xbox buttons open their pop-up here first.
                popup_domains: vec!["external-accounts.gog.com".into()],
            },
        }
    }
}

impl Gog {
    /// `gogdl info`: the build's folder, sizes per language and build id.
    fn info(&self, game: &str, platform: Platform) -> StoreResult<Value> {
        let run = AuthRun::new(&self.data, Some(&self.token()?))?;
        let args: Vec<OsString> = vec![
            "--auth-config-path".into(),
            run.auth_file().into(),
            "info".into(),
            game.into(),
            "--os".into(),
            word(platform).into(),
        ];
        let stop = Deadline(Instant::now() + Duration::from_secs(120));
        let ran = gogdl::run(
            &self.gogdl,
            &args,
            &self.data,
            &self.gogdl_config(),
            &stop,
            &mut |_| {},
        )?;
        self.finish_run(&run)?;
        if !ran.ok() {
            return Err(gogdl::failure("info", &ran));
        }
        serde_json::from_slice(&ran.stdout)
            .map_err(|_| error(codes::STORE_FAILED, "GOG could not describe this game"))
    }

    pub(crate) fn partial(&self, game: &str) -> PathBuf {
        self.data.join("partial").join(game)
    }

    pub(crate) fn gogdl_config(&self) -> PathBuf {
        self.data.join(gogdl::CONFIG)
    }

    /// Drops gogdl's manifest of `game`: with one left, gogdl takes the game as installed and
    /// a download finds "Nothing to do".
    pub(crate) fn forget_manifest(&self, game: &str) -> StoreResult<()> {
        files::remove(&gogdl::manifest(&self.gogdl_config(), game))
    }
}

/// The same in the plan and in a download that goes on.
pub(crate) fn folder_there() -> StoreError {
    error(
        codes::ALREADY_INSTALLED,
        "The game's folder is already there. Import it instead",
    )
}

fn known_route(route: &str) -> StoreResult<()> {
    if route == ROUTE {
        Ok(())
    } else {
        Err(error(codes::ROUTE_UNKNOWN, "This launch route is unknown"))
    }
}

/// The game's primary task from its `goggame-<id>.info`: program, arguments and folder.
fn primary_task(dir: &Path, game: &str) -> Option<(PathBuf, Vec<String>, PathBuf)> {
    let info: Value = files::read(&dir.join(format!("goggame-{game}.info")))
        .ok()
        .flatten()?;
    let tasks = info["playTasks"].as_array()?;
    let task = tasks
        .iter()
        .find(|t| t["isPrimary"] == true && t["type"] == "FileTask")
        .or_else(|| tasks.iter().find(|t| t["type"] == "FileTask"))?;
    let inside = |rel: &str| {
        let rel = PathBuf::from(rel.replace('\\', "/"));
        rel.components()
            .all(|c| matches!(c, Component::Normal(_)))
            .then(|| dir.join(rel))
    };
    let program = inside(task["path"].as_str()?)?;
    let args = task["arguments"]
        .as_str()
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let cwd = match task["workingDir"].as_str().filter(|w| !w.is_empty()) {
        Some(w) => inside(w)?,
        None => program.parent()?.to_path_buf(),
    };
    Some((program, args, cwd))
}

impl Store for GogStore {
    fn identity(&self) -> StoreIdentity {
        identity()
    }

    fn capabilities(&self) -> Capabilities {
        capabilities()
    }

    fn account(&self) -> StoreResult<Account> {
        self.0.account()
    }

    fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
        let mut asked = self.0.asked.lock().unwrap_or_else(|e| e.into_inner());
        match input {
            SignInInput::Start
            | SignInInput::Choose {
                method: SignInMethod::WebPage,
            } => {
                if self.0.signed_in()? {
                    return Err(error(codes::ALREADY_SIGNED_IN, "Sign out of GOG first"));
                }
                *asked = true;
                Ok(Self::web_page())
            }
            SignInInput::Choose { .. } => Err(error(
                codes::METHOD_UNAVAILABLE,
                "GOG signs in on its own page",
            )),
            SignInInput::Cancel => {
                *asked = false;
                Ok(SignInStep::Done {
                    account: self.0.account()?,
                })
            }
            SignInInput::WebPage { finish_url } if *asked => {
                let account = self.0.sign_in(finish_url.expose())?;
                *asked = false;
                Ok(SignInStep::Done { account })
            }
            _ => Err(error(codes::SIGNIN_OUT_OF_ORDER, "Start signing in first")),
        }
    }

    fn sign_out(&self) -> StoreResult<()> {
        *self.0.asked.lock().unwrap_or_else(|e| e.into_inner()) = false;
        self.0.sign_out()
    }

    fn library(&self) -> StoreResult<Vec<StoreGame>> {
        self.0.library()
    }

    fn sync(&self) -> StoreResult<()> {
        self.0.sync()
    }

    fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
        capabilities().require(request.action.into())?;
        let gog = &*self.0;
        let id = request.game.as_str();
        let (game, record) = gog.find(id)?;
        let mut plan = InstallPlan {
            game: id.into(),
            action: request.action,
            title: Some(game.title.clone()),
            cover: game.art.as_ref().and_then(|a| a.cover.clone()),
            locations: vec![],
            download_bytes: None,
            languages: vec![],
            transfer: Some("gogdl".into()),
            payload: Value::Null,
        };
        let mut store = json!({"title": game.title});
        let need_record = || {
            record
                .clone()
                .ok_or_else(|| error(codes::NOT_INSTALLED, "Install the game first"))
        };
        match request.action {
            JobAction::Download | JobAction::Update => {
                plan_transfer(gog, request, &game, record.as_ref(), &mut plan, &mut store)?
            }
            JobAction::Verify | JobAction::Repair | JobAction::Uninstall => {
                need_record()?;
            }
            JobAction::Move => {
                let current = need_record()?;
                let to = request.location.clone().ok_or_else(|| {
                    error(codes::INVALID_REQUEST, "Choose where to move the game")
                })?;
                let checked = move_target(&current.path, &to)?;
                plan.locations = vec![LocationNeed {
                    path: to,
                    bytes: checked.bytes,
                    free: None,
                }];
            }
            JobAction::Import => {
                let source = request.source.as_ref().ok_or_else(|| {
                    error(codes::SOURCE_REQUIRED, "Choose the folder of the game")
                })?;
                store["source"] = json!(source);
            }
        }
        // The adapter's job payload, as the extension host stored it: queued jobs carry over.
        plan.payload = json!({"location": request.location, "store": store});
        Ok(plan)
    }

    fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
        capabilities().require(action.into())?;
        Ok(Arc::new(Worker {
            gog: self.0.clone(),
            action,
        }))
    }

    /// One route, Play; it is blocked until the game is installed.
    fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
        let (_, record) = self.0.find(game)?;
        let build = record.as_ref().and_then(|r| r.build.clone());
        let blockers = match record {
            Some(_) => vec![],
            None => vec![Blocker {
                code: codes::NOT_INSTALLED.into(),
                category: ErrorCategory::Storage,
                message: "Install the game first".into(),
            }],
        };
        Ok(RouteFacts {
            game: game.into(),
            routes: vec![Route {
                id: ROUTE.into(),
                label: "Play".into(),
                blockers,
                evidence: RouteEvidence::select(evidence, game, build.as_deref(), ROUTE),
            }],
            build,
            preferred: Some(ROUTE.into()),
        })
    }

    fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness> {
        known_route(&request.route)?;
        let (_, record) = self.0.find(&request.game)?;
        Ok(Readiness {
            route: ROUTE.into(),
            checks: vec![ReadinessCheck {
                code: codes::NOT_INSTALLED.into(),
                passed: record.is_some_and(|r| r.path.is_dir()),
                message: "Installed".into(),
            }],
            pending: vec![],
        })
    }

    /// A Linux build runs its `start.sh`; any other runs the primary task of its
    /// `goggame-<id>.info` through the compatibility tool (the adapter's `compat: proton`).
    fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
        let record = self
            .0
            .record(&request.game)
            .and_then(|r| r.ok_or_else(|| error(codes::NOT_INSTALLED, "Install the game first")))?;
        known_route(&request.route)?;
        let start = record.path.join("start.sh");
        let native = record.platform == Platform::Linux;
        let (executable, arguments, cwd) = if native && start.is_file() {
            (start, vec![], record.path.clone())
        } else {
            primary_task(&record.path, &request.game).ok_or_else(|| {
                error(
                    codes::INSTALLATION_NOT_READY,
                    "The game's files are incomplete. Repair it",
                )
            })?
        };
        Ok(LaunchRecipe {
            route: ROUTE.into(),
            executable,
            arguments: arguments.into(),
            environment: Default::default(),
            working_directory: Some(cwd),
            compatibility_tool: (!native).then(|| "proton".into()),
            progress_location: None,
            prepare: vec![],
            played_offline: request.offline,
            prefix: None,
        })
    }

    fn cloud(&self, _game: &str, _request: CloudRequest) -> StoreResult<CloudState> {
        Err(error(
            codes::UNSUPPORTED,
            "GOG keeps no cloud progress here",
        ))
    }

    fn extras(&self, _game: Option<&str>) -> StoreResult<mygs_page::Description> {
        Ok(Default::default())
    }

    fn extra_action(
        &self,
        _game: Option<&str>,
        _action: &str,
        _input: Value,
    ) -> StoreResult<Value> {
        Err(error(codes::ACTION_UNKNOWN, "GOG has no such action"))
    }
}

/// Download and Update: `gogdl info` for the folder, sizes and build.
fn plan_transfer(
    gog: &Gog,
    request: &InstallRequest,
    game: &Owned,
    record: Option<&Record>,
    plan: &mut InstallPlan,
    store: &mut Value,
) -> StoreResult<()> {
    let update = request.action == JobAction::Update;
    let platform = match (update, record) {
        (false, Some(_)) => return Err(error(codes::ALREADY_INSTALLED, "The game is installed")),
        (true, None) => return Err(error(codes::NOT_INSTALLED, "Install the game first")),
        (true, Some(r)) => r.platform,
        (false, None) => match request.platform {
            Some(p) if platforms(game).contains(&p) => p,
            Some(_) => {
                return Err(error(
                    codes::PLATFORM_UNAVAILABLE,
                    "GOG has no build for this platform",
                ));
            }
            None => *platforms(game)
                .first()
                .ok_or_else(|| error(codes::PLATFORM_UNAVAILABLE, "GOG has no build to install"))?,
        },
    };
    let location =
        match record {
            Some(r) => r.path.parent().map(Path::to_path_buf),
            None => Some(request.location.clone().ok_or_else(|| {
                error(codes::INVALID_REQUEST, "Choose where to install the game")
            })?),
        };
    let info = gog.info(&game.id, platform)?;
    let lang = request
        .languages
        .iter()
        .map(String::as_str)
        .chain(["en-US"])
        .find(|l| info["size"].get(*l).is_some())
        .unwrap_or("*");
    let size = info["size"].get(lang).unwrap_or(&info["size"]["*"]);
    let (download, disk) = (size["download_size"].as_u64(), size["disk_size"].as_u64());
    // gogdl names the install folder `folder_name`.
    let folder = info["folder_name"].as_str().unwrap_or("");
    if folder.is_empty() || folder.contains('/') || folder == "." || folder == ".." {
        return Err(error(codes::STORE_FAILED, "GOG gave no install folder"));
    }
    if record.is_none()
        && location
            .as_ref()
            .is_some_and(|l| !gog.may_fill(&game.id, &l.join(folder)))
    {
        return Err(folder_there());
    }
    plan.locations = location
        .into_iter()
        .map(|path| LocationNeed {
            path,
            bytes: (if update { download } else { disk }).unwrap_or(0),
            free: None,
        })
        .collect();
    plan.download_bytes = download;
    if lang != "*" {
        plan.languages = vec![lang.into()];
    }
    store["platform"] = json!(word(platform));
    store["folder"] = json!(folder);
    store["lang"] = json!(lang);
    store["bytes"] = json!(disk);
    store["build"] = info["buildId"].clone();
    Ok(())
}
