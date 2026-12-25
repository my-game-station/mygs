//! Amazon Games through the store contract, driving nile. Signed out, nothing runs: the
//! account and library come from local files only, and the library holds installed games.
use crate::files::{self, Data, VERSION};
use crate::nile;
use crate::process::{self, Ended};
use crate::session::{Session, SessionVault, sign_in_required};
use crate::worker::Worker;
use mygs_store_contract::codes::*;
use mygs_store_contract::*;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const ROUTE: &str = "default";
/// The longest a nile call outside a job (sign-in, sync, sizes) may take.
const CALL: Duration = Duration::from_secs(300);

/// `<config>/mygs/amazon`, the data folder the host passes in.
pub fn default_data_dir(config: &Path) -> PathBuf {
    mygs_library::layout::config(config).join("amazon")
}

pub(crate) fn error(category: ErrorCategory, code: &str, message: &str) -> StoreError {
    StoreError::new(category, code, message)
}

pub(crate) fn unreachable() -> StoreError {
    error(
        ErrorCategory::Temporary,
        CONNECTION_REQUIRED,
        "Amazon Games could not be reached",
    )
}

fn unknown(game: &str) -> StoreError {
    error(
        ErrorCategory::Internal,
        GAME_UNKNOWN,
        "This game is not in your Amazon Games library",
    )
    .with_detail(format!("game {}", mygs_library::log::redact(game)))
}

pub(crate) fn not_installed() -> StoreError {
    error(
        ErrorCategory::Storage,
        NOT_INSTALLED,
        "Install the game first",
    )
}

/// The same in the plan and in a download that goes on.
pub(crate) fn folder_there() -> StoreError {
    error(
        ErrorCategory::Conflict,
        ALREADY_INSTALLED,
        "The game's folder is already there. Import it instead",
    )
}

/// nile has no move, and its verify repairs what it finds: no separate repair or move.
fn declared() -> Capabilities {
    Capabilities {
        supported: [
            Capability::Account,
            Capability::Download,
            Capability::Update,
            Capability::Verify,
            Capability::Uninstall,
            Capability::Import,
            Capability::Launch,
        ]
        .into(),
        cloud: CloudCapability::None,
    }
}

pub(crate) struct Inner {
    pub data: Data,
    pub nile: PathBuf,
    pub session: Session,
    /// The login data of the sign-in page shown now: client id, code verifier, serial.
    pending: Mutex<Option<Value>>,
    /// Games a download or import of this process brings back (`Installing`).
    installing: Mutex<BTreeSet<String>>,
}

/// Held from before nile installs a game until its record counts again.
pub(crate) struct Installing<'a>(&'a Inner, String);

impl Drop for Installing<'_> {
    fn drop(&mut self) {
        self.0.installs().remove(&self.1);
    }
}

impl Inner {
    fn installs(&self) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
        self.installing.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes an old record of `game` out first: nile must not go by it.
    pub fn installing(&self, game: &str) -> Installing<'_> {
        self.drop_forgotten();
        self.installs().insert(game.to_owned());
        Installing(self, game.to_owned())
    }

    pub fn drop_forgotten(&self) {
        self.data.drop_forgotten(&self.installs());
    }

    /// Runs nile with the session files when the account is `needed` (or signed in).
    pub fn nile(
        &self,
        args: &[&str],
        needed: bool,
        stop: Option<&dyn StopSignal>,
        each: &mut dyn FnMut(&str),
    ) -> StoreResult<Ended> {
        let _lease = self.session.lease(needed)?;
        let timeout = stop.is_none().then_some(CALL);
        let ended = process::run(&self.nile, &self.data, args, stop, timeout, each);
        self.drop_forgotten();
        ended
    }

    /// A short nile call: its stdout when it ended cleanly.
    fn call(&self, args: &[&str], needed: bool) -> StoreResult<Option<String>> {
        match self.nile(args, needed, None, &mut nile::relay)? {
            Ended::Exited {
                clean: true,
                stdout,
            } => Ok(Some(stdout)),
            Ended::Exited { .. } => Ok(None),
            Ended::Stopped | Ended::TimedOut => Err(unreachable()),
        }
    }

    fn signed_in(&self) -> bool {
        self.data.account().is_some()
    }

    /// The owned games; none while signed out.
    fn owned(&self) -> Vec<Value> {
        if self.signed_in() {
            self.data.library().unwrap_or_default()
        } else {
            Vec::new()
        }
    }

    /// The game's entitlement, or a stand-in for an installed game.
    pub fn find(&self, id: &str) -> StoreResult<Value> {
        if !nile::valid_id(id) {
            return Err(unknown(id));
        }
        if let Some(e) = self.owned().into_iter().find(|e| product_id(e) == Some(id)) {
            return Ok(e);
        }
        self.data
            .record(id)
            .map(|_| json!({"product": {"id": id, "title": self.data.title(id)}}))
            .ok_or_else(|| unknown(id))
    }

    fn sync(&self) -> StoreResult<()> {
        if !self.signed_in() {
            return Err(sign_in_required());
        }
        match self.call(&["library", "sync"], true)? {
            Some(_) if self.data.library().is_some() => Ok(()),
            _ => Err(unreachable()),
        }
    }

    /// `nile install --info --json`: the download size in bytes.
    fn download_size(&self, id: &str) -> StoreResult<u64> {
        self.call(&["install", "--info", "--json", id], true)?
            .as_deref()
            .and_then(nile::last_json)
            .and_then(|v| v["download_size"].as_u64())
            .ok_or_else(unreachable)
    }

    /// Partial data of a download: its folder, then its marker. The folder is renamed aside
    /// first and the marker follows it, so a stopped discard is finished by the next one. Only
    /// the very folder the download made goes; another one at its path (a drive mounted since)
    /// is left alone.
    pub fn discard(
        &self,
        game: &str,
        stop: &dyn mygs_library::sweep::Stop,
    ) -> StoreResult<mygs_library::sweep::Swept> {
        let mut swept = mygs_library::sweep::Swept::default();
        let marker = self.data.partial(game);
        if !nile::valid_id(game) || self.data.record(game).is_some() || !marker.is_file() {
            return Ok(swept);
        }
        let failed = |e: std::io::Error| {
            error(
                ErrorCategory::Storage,
                STORAGE,
                "The partial download could not be removed",
            )
            .with_detail(e.to_string())
        };
        // A folder that held the player's files before the download loses only what it added.
        let started = files::read(&marker).unwrap_or_default();
        let kept = &started["kept"];
        let folder = self.data.partial_path(game).filter(|p| p.is_absolute());
        let unkept = |e: anyhow::Error| failed(std::io::Error::other(format!("{e:#}")));
        // Another folder than the download's, or it is on a drive that is away.
        let left_alone = |path: &Path| -> StoreResult<()> {
            mygs_library::log::line(
                "amazon",
                &format!(
                    "partial download game={game}: its folder is away or not the one it made, left alone"
                ),
            );
            if is_aside(path) {
                return Ok(());
            }
            self.data
                .keep_left_alone(game, path, &started)
                .map_err(unkept)
        };
        if let (Some(path), false) = (&folder, kept.is_null()) {
            if !own_files::is_marked(&started, path) {
                left_alone(path)?;
                std::fs::remove_file(&marker).map_err(failed)?;
                swept.removed += 1;
                return Ok(swept);
            }
            let kept = serde_json::from_value(kept.clone())
                .map_err(|e| failed(std::io::Error::other(e)))?;
            swept = own_files::remove_added(path, &kept, stop)?;
            if swept.stopped || swept.failed > 0 {
                return Ok(swept);
            }
            self.data.keep_folder(game, path).map_err(unkept)?;
        } else if let Some(path) = folder {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            // The game's own path, also when the marker names the renamed folder.
            let own = path.with_file_name(name.strip_prefix(ASIDE).unwrap_or(&name));
            let aside = own.with_file_name(format!(
                "{ASIDE}{}",
                own.file_name().unwrap_or_default().to_string_lossy()
            ));
            if aside != path && own_files::is_marked(&started, &path) {
                std::fs::rename(&path, &aside).map_err(failed)?;
            }
            // Also after a stop between the rename and the marker below.
            if own_files::is_marked(&started, &aside) {
                let mut started = started.clone();
                started["path"] = json!(aside);
                files::write(&marker, &started)
                    .map_err(|e| failed(std::io::Error::other(format!("{e:#}"))))?;
                swept = mygs_library::sweep::remove_tree(&aside, stop).map_err(failed)?;
                if swept.stopped || swept.failed > 0 {
                    return Ok(swept);
                }
                if own.exists() {
                    left_alone(&own)?;
                }
            } else {
                left_alone(&own)?;
            }
        }
        std::fs::remove_file(&marker).map_err(failed)?;
        swept.removed += 1;
        Ok(swept)
    }
}

const ASIDE: &str = ".mygs-removing-";

/// A partial folder a cleanup renamed and did not finish removing.
pub(crate) fn is_aside(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(ASIDE))
}

fn product_id(entitlement: &Value) -> Option<&str> {
    entitlement["product"]["id"]
        .as_str()
        .filter(|id| nile::valid_id(id))
}

pub struct AmazonStore {
    inner: Arc<Inner>,
}

impl AmazonStore {
    /// `data_dir` is the store's data folder (`default_data_dir`), `nile` the pinned nile.
    pub fn new(data_dir: PathBuf, nile: PathBuf, vault: Arc<dyn SessionVault>) -> Self {
        let data = Data(data_dir);
        Self {
            inner: Arc::new(Inner {
                session: Session::new(data.clone(), vault),
                data,
                nile,
                pending: Mutex::new(None),
                installing: Mutex::default(),
            }),
        }
    }

    fn game(&self, entitlement: &Value, id: &str, record: Option<&Value>) -> StoreGame {
        let product = &entitlement["product"];
        let title = product["title"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| self.inner.data.title(id))
            .unwrap_or_else(|| "Amazon game".into());
        let detail = &product["productDetail"];
        let url = |v: &Value| {
            v.as_str()
                .filter(|u| u.starts_with("https://"))
                .map(str::to_owned)
        };
        let ids = vec![Identity {
            scheme: "amazon-adg".into(),
            value: id.into(),
        }];
        let path = record.and_then(|r| r["path"].as_str()).map(PathBuf::from);
        let build = record
            .and_then(|r| r["version"].as_str())
            .map(str::to_owned);
        StoreGame {
            id: id.into(),
            title,
            artwork: Artwork {
                cover: None,
                hero: url(&detail["details"]["backgroundUrl1"]),
                logo: url(&detail["details"]["logoUrl"]),
                icon: url(&detail["iconUrl"]),
            },
            platform: Platform::Windows,
            platforms: vec![Platform::Windows],
            install: if record.is_some() {
                InstallState::Installed
            } else {
                InstallState::NotInstalled
            },
            owner: record.map(|_| InstallOwner::Mygs),
            size: record.and_then(|r| r["size"].as_u64()),
            update_size: None,
            installations: path
                .map(|path| Installation {
                    id: "mygs".into(),
                    path,
                    owner: InstallOwner::Mygs,
                    build: build.clone(),
                })
                .into_iter()
                .collect(),
            build,
            selected_installation: None,
            cloud_saves: None,
            controllers: None,
            // IGDB and SteamGridDB match the game by this id.
            ids: keep_valid_ids(ids).0,
        }
    }

    fn account_now(&self) -> Account {
        if !process::is_executable(&self.inner.nile) {
            return Account {
                state: AccountState::Unavailable,
                message: Some("Amazon Games support unavailable. Reinstall MyGS.".into()),
                ..Account::signed_out()
            };
        }
        match self.inner.data.account() {
            Some(a) => Account {
                state: AccountState::Connected,
                name: a["name"].as_str().map(str::to_owned),
                ..Account::signed_out()
            },
            None => Account::signed_out(),
        }
    }

    fn start_sign_in(&self) -> StoreResult<SignInStep> {
        let inner = &self.inner;
        if inner.signed_in() {
            return Err(error(
                ErrorCategory::Conflict,
                ALREADY_SIGNED_IN,
                "Sign out of Amazon Games first",
            ));
        }
        // nile refuses a new sign-in over a session MyGS no longer keeps.
        inner.data.drop_session();
        let login = inner
            .call(&["auth", "--login", "--non-interactive"], false)?
            .as_deref()
            .and_then(nile::last_json)
            .filter(|l| {
                ["client_id", "code_verifier", "serial", "url"]
                    .iter()
                    .all(|k| l[*k].is_string())
            })
            .ok_or_else(unreachable)?;
        let url = login["url"].as_str().unwrap_or_default().to_owned();
        *inner.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(login);
        Ok(SignInStep::WebPage {
            url,
            finish_prefix: nile::FINISH_PREFIX.into(),
            navigation: WebNavigation {
                allowed_origins: vec!["https://amazon.com".into(), "https://www.amazon.com".into()],
                public_https: true,
                popup_domains: vec![],
            },
        })
    }

    fn finish_sign_in(&self, login: Value, finish: &Secret) -> StoreResult<SignInStep> {
        let inner = &self.inner;
        let rejected = |message: &str| error(ErrorCategory::Account, SIGNIN_REJECTED, message);
        let code = nile::code_from(finish.expose())
            .ok_or_else(|| rejected("Amazon sign in did not finish. Sign in again"))?;
        let text = |k: &str| login[k].as_str().unwrap_or_default().to_owned();
        // shortcut: nile takes the one-time code on its command line (it has no other way);
        // the code is bound to the verifier and is useless once registered. Upgrade if nile
        // learns to read it from stdin.
        let args = [
            "register",
            "--code",
            &code,
            "--client-id",
            &text("client_id"),
            "--code-verifier",
            &text("code_verifier"),
            "--serial",
            &text("serial"),
        ];
        inner.call(&args, false)?;
        let account = inner.session.adopt()?;
        mygs_library::log::line("amazon", &format!("signed in account={account}"));
        if inner.data.library().is_none()
            && let Err(e) = inner.sync()
        {
            mygs_library::log::line("amazon", &format!("first sync failed: {}", e.code));
        }
        Ok(SignInStep::Done {
            account: self.account_now(),
        })
    }
}

/// A relative Windows path from fuel.json, inside `dir`.
fn inside(dir: &Path, rel: &str) -> Option<PathBuf> {
    let rel = PathBuf::from(rel.replace('\\', "/"));
    rel.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then(|| dir.join(rel))
}

/// The game's `fuel.json`: program, arguments and folder.
// shortcut: fuel.json is read as plain JSON; a JSON5 file with comments is refused as
// incomplete. Upgrade if a real game's fuel.json carries comments.
fn fuel(dir: &Path) -> Option<(PathBuf, Vec<String>, PathBuf)> {
    let main = files::read(&dir.join("fuel.json"))?["Main"].clone();
    let program = inside(dir, main["Command"].as_str()?)?;
    let args = main["Args"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let cwd = match main["WorkingSubdirOverride"]
        .as_str()
        .filter(|w| !w.is_empty())
    {
        Some(w) => inside(dir, w)?,
        None => dir.to_path_buf(),
    };
    Some((program, args, cwd))
}

fn known_route(route: &str) -> StoreResult<()> {
    if route == ROUTE {
        Ok(())
    } else {
        Err(error(
            ErrorCategory::Internal,
            ROUTE_UNKNOWN,
            "This game has no such route",
        ))
    }
}

impl Store for AmazonStore {
    fn identity(&self) -> StoreIdentity {
        StoreIdentity {
            id: StoreId::new("amazon").expect("valid id"),
            name: "Amazon Games".into(),
            icon: "/sources/amazon.svg".into(),
        }
    }

    fn capabilities(&self) -> Capabilities {
        declared()
    }

    fn account(&self) -> StoreResult<Account> {
        Ok(self.account_now())
    }

    fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
        let pending = || {
            self.inner
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        };
        match input {
            SignInInput::Start => {
                pending();
                self.start_sign_in()
            }
            SignInInput::Cancel => {
                pending();
                Ok(SignInStep::Done {
                    account: self.account_now(),
                })
            }
            SignInInput::WebPage { finish_url } => match pending() {
                Some(login) => self.finish_sign_in(login, &finish_url),
                None => Err(out_of_order()),
            },
            _ => Err(out_of_order()),
        }
    }

    fn sign_out(&self) -> StoreResult<()> {
        let inner = &self.inner;
        let account = inner.session.account();
        if account.is_none() && !inner.data.account_path().exists() {
            inner.data.drop_session();
            return Ok(());
        }
        // The titles of installed games stay for the library after the list is gone.
        let mut titles = Map::new();
        let library = inner.data.library().unwrap_or_default();
        for id in inner.data.installed().keys() {
            let title = library
                .iter()
                .find(|e| product_id(e) == Some(id))
                .and_then(|e| e["product"]["title"].as_str().map(str::to_owned))
                .or_else(|| inner.data.title(id));
            if let Some(title) = title {
                titles.insert(id.clone(), json!(title));
            }
        }
        inner.data.keep_titles(titles).map_err(|e| {
            error(
                ErrorCategory::Storage,
                STORAGE,
                "MyGS could not write its Amazon Games files",
            )
            .with_detail(format!("{e:#}"))
        })?;
        // Deregisters this device at Amazon; a failure there still signs out here.
        if account.is_some()
            && process::is_executable(&inner.nile)
            && let Err(e) = inner.call(&["auth", "--logout"], true)
        {
            mygs_library::log::line("amazon", &format!("logout failed: {}", e.code));
        }
        inner.session.forget()?;
        for name in ["library.json", "syncpoint.raw"] {
            let _ = std::fs::remove_file(inner.data.nile(name));
        }
        inner.data.drop_session();
        mygs_library::log::line(
            "amazon",
            &format!(
                "signed out account={}",
                account.as_deref().unwrap_or("unknown")
            ),
        );
        Ok(())
    }

    fn library(&self) -> StoreResult<Vec<StoreGame>> {
        let mut installed = self.inner.data.installed();
        let mut seen = BTreeSet::new();
        let mut games = Vec::new();
        for e in self.inner.owned() {
            if let Some(id) = product_id(&e)
                && seen.insert(id.to_owned())
            {
                games.push(self.game(&e, id, installed.remove(id).as_ref()));
            }
        }
        // Installed games stay listed after sign-out.
        for (id, record) in installed {
            if nile::valid_id(&id) {
                games.push(self.game(&Value::Null, &id, Some(&record)));
            }
        }
        Ok(games)
    }

    fn sync(&self) -> StoreResult<()> {
        self.inner.sync()
    }

    fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
        declared().require(request.action.into())?;
        let inner = &self.inner;
        let id = request.game.as_str();
        let game = inner.find(id)?;
        if request.platform.is_some_and(|p| p != Platform::Windows) {
            return Err(error(
                ErrorCategory::Conflict,
                PLATFORM_UNAVAILABLE,
                "Amazon Games has only Windows builds",
            ));
        }
        let title = game["product"]["title"].as_str().map(str::to_owned);
        let record = inner.data.record(id);
        let mut payload = json!({"version": VERSION, "title": title});
        let mut plan = InstallPlan {
            game: id.into(),
            action: request.action,
            title: title.clone(),
            cover: None,
            locations: vec![],
            download_bytes: None,
            languages: vec![],
            transfer: Some("nile".into()),
            payload: Value::Null,
        };
        match request.action {
            JobAction::Download | JobAction::Update => {
                match (request.action, &record) {
                    (JobAction::Download, Some(_)) => {
                        return Err(error(
                            ErrorCategory::Conflict,
                            ALREADY_INSTALLED,
                            "The game is installed",
                        ));
                    }
                    (JobAction::Update, None) => return Err(not_installed()),
                    _ => {}
                }
                if !inner.signed_in() {
                    return Err(sign_in_required());
                }
                let bytes = inner.download_size(id)?;
                let target = match &record {
                    Some(r) => r["path"]
                        .as_str()
                        .and_then(|p| Path::new(p).parent())
                        .map(Path::to_path_buf),
                    None => {
                        let folder = nile::folder_name(title.as_deref().unwrap_or(""), id);
                        let location = request.location.clone().ok_or_else(|| {
                            error(
                                ErrorCategory::Internal,
                                INVALID_REQUEST,
                                "Choose where to install the game",
                            )
                        })?;
                        let dir = location.join(&folder);
                        if !inner.data.may_fill(id, &dir) {
                            return Err(folder_there());
                        }
                        payload["folder"] = json!(folder);
                        payload["location"] = json!(location);
                        Some(location)
                    }
                };
                plan.locations = target
                    .map(|path| LocationNeed {
                        path,
                        bytes,
                        free: None,
                    })
                    .into_iter()
                    .collect();
                plan.download_bytes = Some(bytes);
                payload["bytes"] = json!(bytes);
            }
            JobAction::Verify | JobAction::Uninstall => {
                record.ok_or_else(not_installed)?;
            }
            JobAction::Import => {
                let source = request.source.as_ref().ok_or_else(|| {
                    error(
                        ErrorCategory::Storage,
                        SOURCE_REQUIRED,
                        "Choose the folder of the game",
                    )
                })?;
                payload["source"] = json!(source);
            }
            JobAction::Repair | JobAction::Move => unreachable!("not declared"),
        }
        plan.payload = payload;
        Ok(plan)
    }

    fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
        declared().require(action.into())?;
        Ok(Arc::new(Worker {
            inner: self.inner.clone(),
            action,
        }))
    }

    fn partial_data(&self, busy: &BTreeSet<String>) -> StoreResult<Vec<PartialData>> {
        let data = &self.inner.data;
        let mut out = Vec::new();
        for entry in std::fs::read_dir(data.partial_dir())
            .into_iter()
            .flatten()
            .flatten()
        {
            let game = entry.file_name().to_string_lossy().into_owned();
            if !nile::valid_id(&game) || busy.contains(&game) || data.record(&game).is_some() {
                continue;
            }
            let (bytes, written) = data
                .partial_path(&game)
                .filter(|p| p.is_absolute())
                .map(|p| measure_tree(&p))
                .unwrap_or_default();
            out.push(PartialData {
                game,
                bytes,
                written: written.unwrap_or(std::time::UNIX_EPOCH),
            });
        }
        Ok(out)
    }

    fn discard_partial_data(
        &self,
        game: &str,
        stop: &dyn mygs_library::sweep::Stop,
    ) -> StoreResult<mygs_library::sweep::Swept> {
        self.inner.discard(game, stop)
    }

    /// One route, Play; it is blocked until the game is installed.
    fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
        self.inner.find(game)?;
        let record = self.inner.data.record(game);
        let build = record
            .as_ref()
            .and_then(|r| r["version"].as_str())
            .map(str::to_owned);
        let blockers = match record {
            Some(_) => vec![],
            None => vec![Blocker {
                code: NOT_INSTALLED.into(),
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
        self.inner.find(&request.game)?;
        let dir = self
            .inner
            .data
            .record(&request.game)
            .and_then(|r| r["path"].as_str().map(PathBuf::from));
        let check = |code: &str, passed: bool, message: &str| ReadinessCheck {
            code: code.into(),
            passed,
            message: message.into(),
        };
        Ok(Readiness {
            route: request.route.clone(),
            checks: vec![
                check(NOT_INSTALLED, dir.is_some(), "Install the game first"),
                check(
                    INSTALLATION_NOT_READY,
                    dir.as_deref().is_none_or(|d| fuel(d).is_some()),
                    "The game's files are incomplete. Check them",
                ),
            ],
            pending: vec![],
        })
    }

    fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
        let inner = &self.inner;
        let game = inner.find(&request.game)?;
        known_route(&request.route)?;
        let record = inner.data.record(&request.game).ok_or_else(not_installed)?;
        let dir = PathBuf::from(record["path"].as_str().unwrap_or_default());
        let (program, args, cwd) = fuel(&dir).ok_or_else(|| {
            error(
                ErrorCategory::Conflict,
                INSTALLATION_NOT_READY,
                "The game's files are incomplete. Check them",
            )
        })?;
        // The Amazon Games SDK the game may load, where nile sets it up.
        let sdk = inner.data.nile("SDK/Amazon Games Services");
        let path = |p: PathBuf| p.to_string_lossy().into_owned();
        let mut environment = std::collections::BTreeMap::from([
            ("FUEL_DIR".to_owned(), path(sdk.join("Legacy"))),
            (
                "AMAZON_GAMES_SDK_PATH".to_owned(),
                path(sdk.join("AmazonGamesSDK")),
            ),
            (
                "AMAZON_GAMES_FUEL_DISPLAY_NAME".to_owned(),
                inner
                    .data
                    .account()
                    .and_then(|a| a["name"].as_str().map(str::to_owned))
                    .unwrap_or_default(),
            ),
        ]);
        for (key, value) in [
            ("AMAZON_GAMES_FUEL_ENTITLEMENT_ID", &game["id"]),
            ("AMAZON_GAMES_FUEL_PRODUCT_SKU", &game["product"]["sku"]),
        ] {
            if let Some(text) = value.as_str() {
                environment.insert(key.into(), text.into());
            }
        }
        Ok(LaunchRecipe {
            route: ROUTE.into(),
            executable: program,
            arguments: args.into(),
            environment,
            working_directory: Some(cwd),
            compatibility_tool: Some("proton".into()),
            progress_location: None,
            prepare: vec![],
            played_offline: request.offline,
            prefix: None,
        })
    }

    fn cloud(&self, _game: &str, _request: CloudRequest) -> StoreResult<CloudState> {
        Err(error(
            ErrorCategory::Unsupported,
            UNSUPPORTED,
            "Amazon Games keeps no cloud progress",
        ))
    }

    fn extras(&self, _game: Option<&str>) -> StoreResult<mygs_page::Description> {
        Ok(mygs_page::Description::default())
    }

    fn extra_action(
        &self,
        _game: Option<&str>,
        _action: &str,
        _input: Value,
    ) -> StoreResult<Value> {
        Err(error(
            ErrorCategory::Unsupported,
            ACTION_UNKNOWN,
            "Amazon Games has no such action",
        ))
    }
}

fn out_of_order() -> StoreError {
    error(
        ErrorCategory::Account,
        SIGNIN_OUT_OF_ORDER,
        "Start signing in first",
    )
}
