//! Version-bound observations. Launch evidence never implies online/Cloud/anti-cheat support.
//!
//! The evidence lives in the shared record (`mygs_store_contract::EvidenceStore`) in the
//! Steam root, keyed by store `steam`, app id and route (`standalone`, `client`). The build
//! is the installation fingerprint below, so a changed installation reads as no evidence.
//! Launch evidence, its failure and the Cloud, online and anti-cheat facts sit on the
//! standalone route; a client launch marks its own route and the last route.
use crate::policy::Backend;
use anyhow::{Context, Result, ensure};
pub use mygs_store_contract::Evidence;
use mygs_store_contract::{
    ErrorCategory, EvidenceStore, GameEvidence, GameRouteEvidence, RouteEvidence, StoreId,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::os::unix::fs::MetadataExt;
use std::{collections::BTreeMap, path::Path};
use std::{
    fs,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
};

/// The store id of the shared record.
pub const STORE: &str = "steam";
/// Route ids of the shared record.
pub const STANDALONE: &str = "standalone";
pub const CLIENT: &str = "client";

fn store_id() -> StoreId {
    StoreId::new(STORE).expect("valid store id")
}
pub fn route_id(route: Backend) -> &'static str {
    match route {
        Backend::Standalone => STANDALONE,
        Backend::Hybrid => CLIENT,
    }
}
pub fn backend_of(route: &str) -> Option<Backend> {
    match route {
        STANDALONE => Some(Backend::Standalone),
        CLIENT => Some(Backend::Hybrid),
        _ => None,
    }
}

fn file_identity(path: &Path) -> Value {
    let metadata = path.metadata().ok();
    json!({"path":path,"stat":metadata.map(|meta|(meta.dev(),meta.ino(),meta.len(),meta.mtime(),meta.mtime_nsec(),meta.ctime(),meta.ctime_nsec()))})
}
fn actual_installation(game: &crate::OwnedGame, app: &str) -> Result<Value> {
    let installed = game
        .install_path
        .as_deref()
        .context("Installed copy is unavailable")?;
    let common = installed
        .parent()
        .filter(|path| path.file_name() == Some(std::ffi::OsStr::new("common")))
        .context("Steam installation directory is unavailable")?;
    let apps = common
        .parent()
        .filter(|path| path.file_name() == Some(std::ffi::OsStr::new("steamapps")))
        .context("Steam manifest directory is unavailable")?;
    let bytes = crate::state_files::read_bytes(
        &apps.join(format!("appmanifest_{app}.acf")),
        4 * 1024 * 1024,
        false,
    )?
    .context("Installed Steam manifest is unavailable")?;
    let manifest = crate::vdf::parse(&bytes).context("Installed Steam manifest is invalid")?;
    let state = manifest
        .get("AppState")
        .and_then(Value::as_object)
        .context("Installed Steam manifest is invalid")?;
    ensure!(
        state.get("appid").and_then(Value::as_str) == Some(app),
        "Installed Steam identity changed"
    );
    ensure!(
        state.get("buildid").and_then(Value::as_str) == game.version.as_deref(),
        "Steam changed this build. Refresh its library before recording compatibility"
    );
    ensure!(
        state.get("installdir").and_then(Value::as_str)
            == installed.file_name().and_then(|name| name.to_str()),
        "Installed Steam directory changed"
    );
    ensure!(
        state
            .get("StateFlags")
            .and_then(Value::as_str)
            .and_then(|flags| flags.parse::<u64>().ok())
            == Some(4),
        "Steam installation is not complete"
    );
    let depots = state
        .get("InstalledDepots")
        .filter(|value| value.is_object())
        .context("Installed Steam depots are unavailable")?;
    let config = state.get("UserConfig").and_then(Value::as_object);
    let executable = &game
        .launch
        .as_ref()
        .context("Installed game executable is unavailable")?
        .executable;
    let base = installed.canonicalize()?;
    // A store link has no program file: the link itself is the launch's identity.
    let executable = if crate::steam::launch_link(executable) {
        json!({ "link": executable })
    } else {
        ensure!(
            executable.is_absolute(),
            "Installed game executable is invalid"
        );
        let canonical = executable.canonicalize()?;
        ensure!(
            canonical.starts_with(&base) && canonical != base,
            "Installed game executable escaped its directory"
        );
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(executable)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))? == canonical,
            "Installed game executable changed or is a symbolic link"
        );
        json!({"path":canonical,"stat":(meta.dev(),meta.ino(),meta.len(),meta.mtime(),meta.mtime_nsec(),meta.ctime(),meta.ctime_nsec())})
    };
    Ok(
        json!({"install":base,"appid":app,"buildid":state.get("buildid"),"installdir":state.get("installdir"),"depots":depots,
        "platformSource":config.and_then(|c|c.get("platform_override_source")),"platformDestination":config.and_then(|c|c.get("platform_override_dest")),"language":config.and_then(|c|c.get("language")),
        "executable":executable}),
    )
}
/// Installing or updating a shared app (Ubisoft Connect) can fix a game, so it voids old evidence.
fn shared_identity(game: &crate::OwnedGame) -> Vec<Value> {
    let library = game
        .install_path
        .as_deref()
        .and_then(Path::parent)
        .and_then(Path::parent);
    crate::steam::required_shared_apps(game)
        .iter()
        .map(|id| json!({"app":id,"manifest":library.map(|apps|file_identity(&apps.join(format!("appmanifest_{id}.acf"))))}))
        .collect()
}
fn fingerprint(root: &Path, app: &str) -> Result<String> {
    let game = crate::discover_cached_library(root)?
        .games
        .into_iter()
        .find(|game| game.app_id == app && game.installed)
        .context("Install this Steam game before recording compatibility")?;
    ensure!(
        game.version
            .as_deref()
            .is_some_and(|version| !version.is_empty()),
        "Installed version is unavailable"
    );
    if let Some(selected) = crate::installation::preferred_installation(root, app)? {
        let installed = game
            .install_path
            .as_deref()
            .context("Installed copy is unavailable")?;
        ensure!(
            selected == crate::installation::installation_id(app, installed)?,
            "This installation has no matching compatibility evidence"
        );
    }
    let installed = actual_installation(&game, app)?;
    let shared = shared_identity(&game);
    let runtime = if game.platform == "linux" {
        None
    } else {
        let shared = mygs_runners::CompatibilityConfig::root_from_home()?;
        let id = format!("{:x}", Sha256::digest(format!("steam:{app}")));
        let overrides = mygs_runners::game_settings(&shared, &id)?;
        let config = overrides.effective_runtime(&shared)?;
        config.resolve(&crate::steam::runtime_catalogue(&config)?)?.map(
            |runner| json!({"identity":file_identity(&runner.path),"version":runner.version,"family":runner.family}),
        )
    };
    let account = crate::credentials::read_metadata(root)?.map(|account| account.steam_id);
    let mut identity = json!({"account":account,"app":app,"version":game.version,"path":game.install_path,"platform":game.platform,"installed":installed,"runtime":runtime,"core":crate::standalone::RuntimeConfig::from_env().ok().map(|config|file_identity(&config.binary))});
    // Only games with shared apps get the key, so every other game keeps its evidence.
    if !shared.is_empty() {
        identity["shared"] = json!(shared);
    }
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&identity)?)
    ))
}
/// The game's shared record, or an empty one.
fn load(root: &Path, app: &str) -> Result<GameEvidence> {
    crate::valid_app(app)?;
    Ok(EvidenceStore::new(root)
        .load(&store_id(), app)?
        .unwrap_or_else(|| GameEvidence::new(store_id(), app)))
}
/// The shared record and its build, or no evidence when the installation has no fingerprint.
fn current(root: &Path, app: &str) -> Result<(GameEvidence, Option<String>)> {
    crate::valid_app(app)?;
    Ok(match fingerprint(root, app) {
        Ok(fingerprint) => (load(root, app)?, Some(fingerprint)),
        Err(_) => (GameEvidence::new(store_id(), app), None),
    })
}
pub fn view(root: &Path, app: &str) -> Result<Value> {
    let (game, build) = current(root, app)?;
    let record = game.route(build.as_deref(), STANDALONE);
    let last = game.last_route(build.as_deref()).and_then(backend_of);
    Ok(
        json!({"appId":app,"launch":record.launch,"failure":record.failure,"cloud":record.cloud,"online":record.online,"antiCheat":record.anti_cheat,"lastRoute":last}),
    )
}
/// Both routes of the current build.
pub fn game_view(root: &Path, app: &str) -> Result<GameRouteEvidence> {
    let (game, build) = current(root, app)?;
    Ok(GameRouteEvidence {
        store: store_id(),
        game: app.into(),
        routes: [STANDALONE, CLIENT]
            .into_iter()
            .map(|route| (route.to_owned(), game.route(build.as_deref(), route)))
            .collect::<BTreeMap<_, RouteEvidence>>(),
        last_route: game.last_route(build.as_deref()).map(str::to_owned),
    })
}
/// A launch that ran another installation or a one-attempt runtime says nothing
/// about the saved default, so it records no evidence.
pub fn attempt_matches_saved(
    root: &Path,
    app: &str,
    environment: &BTreeMap<String, String>,
) -> Result<()> {
    let installed = crate::discover_cached_library(root)?
        .games
        .into_iter()
        .find(|game| game.app_id == app && game.installed)
        .and_then(|game| game.install_path)
        .context("Installed copy is unavailable")?;
    let observed = environment
        .get("MYGS_STEAM_INSTALL_PATH")
        .context("Completed installation identity is unavailable")?;
    ensure!(
        Path::new(observed).canonicalize()? == installed.canonicalize()?,
        "The completed game used another installation"
    );
    if let Some(binding) = environment.get("MYGS_RUNNER_BINDING") {
        let binding: mygs_runners::RunnerBinding = serde_json::from_str(binding)?;
        let shared = mygs_runners::CompatibilityConfig::root_from_home()?;
        let id = format!("{:x}", Sha256::digest(format!("steam:{app}")));
        let config = mygs_runners::game_settings(&shared, &id)?.effective_runtime(&shared)?;
        ensure!(
            config
                .resolve(&crate::steam::runtime_catalogue(&config)?)?
                .is_some_and(
                    |runner| runner.path == binding.path && runner.version == binding.version
                ),
            "The completed runtime differs from the saved selection"
        );
    }
    Ok(())
}
/// Applies `change` to the record of the current fingerprint, then writes and verifies it.
fn update(
    root: &Path,
    app: &str,
    change: impl FnOnce(&mut GameEvidence, Option<&str>, u64),
) -> Result<()> {
    let fingerprint = fingerprint(root, app)?;
    load(root, app)?;
    EvidenceStore::new(root).update(&store_id(), app, Some(&fingerprint), |game| {
        change(
            game,
            Some(&fingerprint),
            mygs_store_contract::evidence::now(),
        )
    })?;
    Ok(())
}
/// The game window appeared and the game still ran after `WORKS_AFTER`. A client
/// route marks only its own route and the last route; routing reads the standalone one.
pub fn record_works(root: &Path, app: &str, route: Backend) -> Result<()> {
    update(root, app, |game, build, at| {
        game.record_works(build, route_id(route), at)
    })
}
/// A standalone launch ended before it was playable (see `exit_verdict`).
pub fn record_failed(root: &Path, app: &str, category: ErrorCategory) -> Result<()> {
    update(root, app, |game, build, at| {
        game.record_failed(build, STANDALONE, category, at)
    })
}
/// "Didn't work right": the game plays through Steam from now on, and this build
/// is not tried standalone automatically.
pub fn report_problem(root: &Path, app: &str) -> Result<()> {
    crate::policy::save_game_preference(root, app, Some(crate::policy::Preference::Hybrid))?;
    match record_failed(root, app, ErrorCategory::Unsupported) {
        Ok(()) => Ok(()),
        // The choice alone routes to Steam; an uninstalled copy has no build to mark.
        Err(error) => {
            mygs_library::log::line(
                "steam",
                &format!("problem report kept the Steam choice only: {error:#}"),
            );
            Ok(())
        }
    }
}
/// Routing facts for the current build: launch evidence and whether a game requirement rules
/// standalone out, anti-cheat from the record or a store launcher the copy starts by itself.
/// A build that worked standalone keeps standalone. The launcher needs the Steam app only
/// while the installed core lacks `SteamClient023` (the core follows Valve's latest build).
pub fn route_evidence(
    root: &Path,
    app: &str,
    core_steam_clients: &[String],
) -> (crate::policy::Evidence, bool) {
    let (evidence, anti_cheat) = recorded_evidence(root, app);
    let launcher = evidence != crate::policy::Evidence::Working
        && !core_steam_clients
            .iter()
            .any(|version| version == crate::required_launcher::STEAM_CLIENT)
        && crate::discover_cached_library(root)
            .ok()
            .and_then(|library| {
                let game = library
                    .games
                    .into_iter()
                    .find(|game| game.app_id == app && game.installed)?;
                crate::required_launcher::required(&game)
            })
            .inspect(|launcher| {
                mygs_library::log::line(
                    "steam",
                    &format!("route blocker=game_requirement launcher={launcher} app={app}"),
                );
            })
            .is_some();
    (evidence, anti_cheat || launcher)
}
/// Installed games whose launch would go to the Steam app while it is not installed show that in
/// the library instead of Ready: only a game requirement does. A Steam choice is ignored
/// without the Steam app, so the game plays with MyGS.
pub fn mark_steam_app_needed(
    root: &Path,
    games: &mut [crate::steam::SteamGame],
    core_steam_clients: &[String],
    steam_app_installed: bool,
) {
    if steam_app_installed {
        return;
    }
    for game in games
        .iter_mut()
        .filter(|game| game.installed && game.launch.is_some() && game.reason.is_empty())
    {
        if route_evidence(root, &game.app_id, core_steam_clients).1 {
            game.reason = mygs_store_contract::codes::CLIENT_REQUIRED.into();
        }
    }
}
fn recorded_evidence(root: &Path, app: &str) -> (crate::policy::Evidence, bool) {
    let Ok(fingerprint) = fingerprint(root, app) else {
        return (crate::policy::Evidence::Unknown, false);
    };
    let game = match load(root, app) {
        Ok(game) => game,
        Err(error) => {
            mygs_library::log::line("steam", &format!("route evidence unreadable: {error:#}"));
            return (crate::policy::Evidence::Unknown, false);
        }
    };
    let record = game.route(Some(&fingerprint), STANDALONE);
    let evidence = match record.launch {
        Evidence::Unknown => crate::policy::Evidence::Unknown,
        Evidence::Working => crate::policy::Evidence::Working,
        Evidence::Unsupported => crate::policy::Evidence::Failed,
    };
    (evidence, record.anti_cheat == Evidence::Unsupported)
}
/// The category a failed launch (`Verdict::Failed`) is recorded with. Why the game exited
/// early is not known, so it is `Internal`, as records from before typed categories read.
pub const EXIT_FAILURE: ErrorCategory = ErrorCategory::Internal;
/// "Works" needs the window and this long a run.
pub const WORKS_AFTER: std::time::Duration = std::time::Duration::from_secs(120);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Works,
    /// The word names the exit for the log.
    Failed(&'static str),
}
/// While the game runs: Works once the window appeared and `WORKS_AFTER` passed.
/// `window` is `None` when the session has no window signal.
pub fn running_verdict(window: Option<bool>, ran: std::time::Duration) -> Option<Verdict> {
    (window == Some(true) && ran >= WORKS_AFTER).then_some(Verdict::Works)
}
/// After a natural exit. A clean exit after the window appeared records nothing,
/// so a player who quits quickly is not marked failed.
pub fn exit_verdict(
    window: Option<bool>,
    ran: std::time::Duration,
    success: bool,
) -> Option<Verdict> {
    if window == Some(false) {
        Some(Verdict::Failed("game_exited_before_window"))
    } else if !success && ran < WORKS_AFTER {
        Some(Verdict::Failed("game_exited_with_error"))
    } else {
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    fn manifest(game: &crate::OwnedGame, build: &str, depot: &str, last_played: &str) {
        let install = game.install_path.as_ref().unwrap();
        let apps = install.parent().unwrap().parent().unwrap();
        std::fs::write(apps.join("appmanifest_620.acf"),format!(r#""AppState" {{ "appid" "620" "buildid" "{build}" "StateFlags" "4" "installdir" "Game" "LastPlayed" "{last_played}" "LastOwner" "76561198000000000" "InstalledDepots" {{ "621" {{ "manifest" "{depot}" "size" "6" }} }} "UserConfig" {{ "language" "english" "platform_override_source" "linux" "platform_override_dest" "linux" }} }}"#)).unwrap();
    }
    fn fixture() -> (
        tempfile::TempDir,
        crate::OwnedGame,
        BTreeMap<String, String>,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let install = temp.path().join("steamapps/common/Game");
        std::fs::create_dir_all(&install).unwrap();
        let executable = install.join("game");
        std::fs::write(&executable, b"binary").unwrap();
        let game = crate::OwnedGame {
            app_id: "620".into(),
            platform: "linux".into(),
            installed: true,
            version: Some("1".into()),
            install_path: Some(install.clone()),
            launch: Some(crate::Launch {
                executable,
                cwd: install.clone(),
                ..Default::default()
            }),
            ..Default::default()
        };
        manifest(&game, "1", "101", "0");
        crate::service::write_json(
            &temp.path().join("library.json"),
            &crate::SteamLibrary {
                games: vec![game.clone()],
                synced_at: None,
            },
        )
        .unwrap();
        let environment = [(
            "MYGS_STEAM_INSTALL_PATH".into(),
            install.to_string_lossy().into_owned(),
        )]
        .into();
        (temp, game, environment)
    }
    #[test]
    fn installing_a_shared_app_changes_the_fingerprint_input() {
        let (root, mut game, _) = fixture();
        game.platform = "windows".into();
        game.required_prerequisites = vec!["steam_shared_app:4099820".into()];
        let before = shared_identity(&game);
        std::fs::write(root.path().join("steamapps/appmanifest_4099820.acf"), b"x").unwrap();
        let after = shared_identity(&game);
        assert_eq!(before.len(), 1);
        assert_ne!(before, after);
        game.platform = "linux".into();
        assert!(shared_identity(&game).is_empty());
    }
    #[test]
    fn a_copy_that_starts_ubisoft_connect_plays_through_the_steam_app_until_it_worked() {
        use crate::policy::{Blocker, Official, Route, Session, ToolFact};
        let (root, mut game, _) = fixture();
        let route = |root: &Path| {
            crate::policy::route(&crate::policy::RouteFacts {
                choice: None,
                evidence: route_evidence(root, "620", &[]).0,
                blocked_by_game: route_evidence(root, "620", &[]).1,
                session: Session::Usable,
                official: Official::Closed,
                official_idle: false,
                steam_tool: ToolFact::NotWindows,
                no_backup_space: false,
                update_pending: false,
                steam_app_copy: false,
                location: None,
            })
        };
        assert_eq!(route(root.path()), Ok(Route::Standalone));
        game.launch.as_mut().unwrap().args = vec!["-uplay_steam_mode".into()];
        let library = crate::SteamLibrary {
            games: vec![game],
            synced_at: None,
        };
        crate::service::write_json(&root.path().join("library.json"), &library).unwrap();
        assert_eq!(
            route(root.path()),
            Ok(Route::SteamClient(Blocker::GameRequirement))
        );
        // A core that exports the interface Ubisoft Connect asks for plays it standalone.
        let latest = ["SteamClient022".to_string(), "SteamClient023".to_string()];
        assert!(!route_evidence(root.path(), "620", &latest).1);
        let environment = [(
            "MYGS_STEAM_INSTALL_PATH".into(),
            library.games[0]
                .install_path
                .as_ref()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        )]
        .into();
        attempt_matches_saved(root.path(), "620", &environment).unwrap();
        record_works(root.path(), "620", Backend::Standalone).unwrap();
        assert_eq!(route(root.path()), Ok(Route::Standalone));
    }
    #[test]
    fn a_game_that_needs_the_missing_steam_app_says_so_in_the_library() {
        let (root, mut game, _) = fixture();
        game.launch.as_mut().unwrap().args = vec!["-uplay_steam_mode".into()];
        let library = crate::SteamLibrary {
            games: vec![game.clone()],
            synced_at: None,
        };
        crate::service::write_json(&root.path().join("library.json"), &library).unwrap();
        let listed = |installed: bool, versions: &[String]| {
            let mut games = vec![crate::steam::SteamGame {
                id: "steam-620".into(),
                app_id: "620".into(),
                name: "Portal 2".into(),
                directory: game.install_path.clone().unwrap(),
                installed: true,
                reason: String::new(),
                launch: Some(crate::steam::SteamLaunch {
                    executable: "/game".into(),
                    args: vec![],
                    cwd: "/".into(),
                    env: Default::default(),
                    stream_env: Default::default(),
                    visibility: mss_session::ProcessVisibility::HostSteam,
                    setup: None,
                    shared_apps: vec![],
                    missing_shared: vec![],
                }),
            }];
            mark_steam_app_needed(root.path(), &mut games, versions, installed);
            games.remove(0).reason
        };
        assert_eq!(listed(false, &[]), "client-required");
        assert_eq!(listed(true, &[]), "");
        assert_eq!(listed(false, &["SteamClient023".to_string()]), "");
        // A Steam choice alone does not need the missing Steam app.
        crate::policy::save_game_preference(
            root.path(),
            "620",
            Some(crate::policy::Preference::Hybrid),
        )
        .unwrap();
        assert_eq!(listed(false, &["SteamClient023".to_string()]), "");
    }
    fn evidence(root: &Path) -> crate::policy::Evidence {
        route_evidence(root, "620", &[]).0
    }
    /// The shared record of app 620; asserts it lives in the test root.
    fn shared(root: &Path) -> std::path::PathBuf {
        let path = EvidenceStore::new(root).path(&store_id(), "620").unwrap();
        assert_eq!(path, root.join("route-evidence-steam-620.json"));
        path
    }
    #[test]
    fn steam_routes_are_named_standalone_and_client() {
        assert_eq!(route_id(Backend::Standalone), "standalone");
        assert_eq!(route_id(Backend::Hybrid), "client");
        assert_eq!(backend_of("standalone"), Some(Backend::Standalone));
        assert_eq!(backend_of("client"), Some(Backend::Hybrid));
        assert_eq!(backend_of("direct"), None);
        assert_eq!(
            crate::contract::ROUTE_STANDALONE,
            route_id(Backend::Standalone)
        );
        assert_eq!(crate::contract::ROUTE_CLIENT, route_id(Backend::Hybrid));
    }

    #[test]
    fn the_neutral_view_lists_both_routes_of_the_current_build() {
        let (root, _, _) = fixture();
        record_works(root.path(), "620", Backend::Hybrid).unwrap();
        record_failed(root.path(), "620", EXIT_FAILURE).unwrap();
        let view = game_view(root.path(), "620").unwrap();
        assert_eq!(view.store.as_str(), "steam");
        assert_eq!(view.game, "620");
        assert_eq!(view.routes["standalone"].launch, Evidence::Unsupported);
        assert_eq!(view.routes["client"].launch, Evidence::Working);
        assert_eq!(view.last_route.as_deref(), Some("standalone"));
        let empty = tempfile::tempdir().unwrap();
        let none = game_view(empty.path(), "620").unwrap();
        assert!(none.routes.values().all(|r| *r == RouteEvidence::default()));
        assert_eq!(none.last_route, None);
    }

    #[test]
    fn a_different_installation_or_runtime_invalidates_every_old_claim() {
        let (root, _, _) = fixture();
        EvidenceStore::new(root.path())
            .update(&store_id(), "620", Some("old"), |game| {
                game.edit(Some("old"), STANDALONE, 1, |record| {
                    record.launch = Evidence::Working;
                    record.cloud = Evidence::Working;
                })
            })
            .unwrap();
        let value = view(root.path(), "620").unwrap();
        assert_eq!(value["launch"], "unknown");
        assert_eq!(value["cloud"], "unknown");
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Unknown);
    }
    #[test]
    fn works_marks_only_launch_and_the_route() {
        let (root, _, environment) = fixture();
        attempt_matches_saved(root.path(), "620", &environment).unwrap();
        record_works(root.path(), "620", Backend::Hybrid).unwrap();
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Unknown);
        assert_eq!(view(root.path(), "620").unwrap()["lastRoute"], "hybrid");
        record_works(root.path(), "620", Backend::Standalone).unwrap();
        let value = view(root.path(), "620").unwrap();
        assert_eq!(value["launch"], "working");
        assert_eq!(value["lastRoute"], "standalone");
        assert_eq!(value["cloud"], "unknown");
        assert_eq!(value["online"], "unknown");
        assert_eq!(value["antiCheat"], "unknown");
        assert!(value.get("candidate").is_none());
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Working);
    }
    #[test]
    fn failed_records_its_category_and_routes_away_from_standalone() {
        let (root, _, _) = fixture();
        record_failed(root.path(), "620", EXIT_FAILURE).unwrap();
        let value = view(root.path(), "620").unwrap();
        assert_eq!(value["launch"], "unsupported");
        assert_eq!(value["failure"]["category"], "internal");
        assert!(value["failure"]["at"].as_u64().unwrap() > 0);
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Failed);
        record_works(root.path(), "620", Backend::Standalone).unwrap();
        assert!(view(root.path(), "620").unwrap()["failure"].is_null());
    }
    #[test]
    fn a_new_build_fingerprint_resets_evidence() {
        let (root, mut game, _) = fixture();
        record_failed(root.path(), "620", EXIT_FAILURE).unwrap();
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Failed);
        game.version = Some("2".into());
        manifest(&game, "2", "202", "0");
        crate::service::write_json(
            &root.path().join("library.json"),
            &crate::SteamLibrary {
                games: vec![game],
                synced_at: None,
            },
        )
        .unwrap();
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Unknown);
        assert_eq!(view(root.path(), "620").unwrap()["launch"], "unknown");
    }
    #[test]
    fn reported_problem_saves_the_steam_choice_and_marks_the_build() {
        let (root, _, _) = fixture();
        report_problem(root.path(), "620").unwrap();
        assert_eq!(
            crate::policy::game_preference(root.path(), "620").unwrap(),
            Some(crate::policy::Preference::Hybrid)
        );
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Failed);
        assert_eq!(
            view(root.path(), "620").unwrap()["failure"]["category"],
            "unsupported"
        );
        let empty = tempfile::tempdir().unwrap();
        report_problem(empty.path(), "620").unwrap();
        assert_eq!(
            crate::policy::game_preference(empty.path(), "620").unwrap(),
            Some(crate::policy::Preference::Hybrid)
        );
        assert!(report_problem(empty.path(), "../620").is_err());
    }
    #[test]
    fn anti_cheat_unsupported_is_a_game_requirement() {
        let (root, _, _) = fixture();
        assert!(!route_evidence(root.path(), "620", &[]).1);
        update(root.path(), "620", |game, build, at| {
            game.edit(build, STANDALONE, at, |record| {
                record.anti_cheat = Evidence::Unsupported
            })
        })
        .unwrap();
        assert!(route_evidence(root.path(), "620", &[]).1);
    }
    #[test]
    fn works_needs_the_window_and_120_seconds() {
        let early = Duration::from_secs(119);
        assert_eq!(running_verdict(Some(true), early), None);
        assert_eq!(
            running_verdict(Some(true), WORKS_AFTER),
            Some(Verdict::Works)
        );
        assert_eq!(running_verdict(Some(false), Duration::from_secs(600)), None);
        assert_eq!(running_verdict(None, Duration::from_secs(600)), None);
    }
    #[test]
    fn failed_only_before_the_window_or_for_an_early_error_exit() {
        let early = Duration::from_secs(5);
        let late = Duration::from_secs(300);
        assert_eq!(
            exit_verdict(Some(false), late, true),
            Some(Verdict::Failed("game_exited_before_window"))
        );
        assert_eq!(
            exit_verdict(Some(true), early, false),
            Some(Verdict::Failed("game_exited_with_error"))
        );
        assert_eq!(
            exit_verdict(None, early, false),
            Some(Verdict::Failed("game_exited_with_error"))
        );
        // A clean exit after the window appeared records nothing.
        assert_eq!(exit_verdict(Some(true), early, true), None);
        assert_eq!(exit_verdict(Some(true), late, false), None);
        assert_eq!(exit_verdict(None, early, true), None);
    }
    #[test]
    fn absence_never_counts_as_evidence() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(evidence(temp.path()), crate::policy::Evidence::Unknown);
        assert!(record_works(temp.path(), "620", Backend::Standalone).is_err());
        assert_eq!(view(temp.path(), "620").unwrap()["online"], "unknown");
        assert!(view(temp.path(), "../620").is_err());
        assert!(!shared(temp.path()).exists());
    }
    #[test]
    fn an_actual_steam_update_invalidates_evidence_while_the_library_cache_is_stale() {
        let (root, game, environment) = fixture();
        record_works(root.path(), "620", Backend::Standalone).unwrap();
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Working);
        manifest(&game, "2", "202", "0");
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Unknown);
        assert_eq!(view(root.path(), "620").unwrap()["launch"], "unknown");
        assert!(record_works(root.path(), "620", Backend::Standalone).is_err());
        let _ = environment;
    }
    #[test]
    fn another_installation_never_records_evidence() {
        let (root, _, _) = fixture();
        assert!(
            attempt_matches_saved(
                root.path(),
                "620",
                &[(
                    "MYGS_STEAM_INSTALL_PATH".into(),
                    root.path().to_string_lossy().into_owned()
                )]
                .into()
            )
            .is_err()
        );
    }
    #[test]
    fn replacing_the_actual_executable_invalidates_same_build_evidence() {
        let (root, game, _) = fixture();
        record_works(root.path(), "620", Backend::Standalone).unwrap();
        std::fs::write(
            &game.launch.as_ref().unwrap().executable,
            b"a different binary length",
        )
        .unwrap();
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Unknown);
    }
    #[test]
    fn depot_and_language_changes_invalidate_but_activity_fields_do_not() {
        let (root, game, _) = fixture();
        record_works(root.path(), "620", Backend::Standalone).unwrap();
        manifest(&game, "1", "101", "9999");
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Working);
        manifest(&game, "1", "303", "9999");
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Unknown);
        manifest(&game, "1", "101", "9999");
        let apps = game
            .install_path
            .as_ref()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let path = apps.join("appmanifest_620.acf");
        let bytes = std::fs::read_to_string(&path)
            .unwrap()
            .replace("english", "french");
        std::fs::write(path, bytes).unwrap();
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Unknown);
    }
    #[test]
    fn linked_manifests_and_executables_never_reuse_old_evidence() {
        let (root, game, _) = fixture();
        record_works(root.path(), "620", Backend::Standalone).unwrap();
        let apps = game
            .install_path
            .as_ref()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let path = apps.join("appmanifest_620.acf");
        let original = apps.join("original.acf");
        std::fs::rename(&path, &original).unwrap();
        std::os::unix::fs::symlink(&original, &path).unwrap();
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Unknown);
        let (root, game, _) = fixture();
        record_works(root.path(), "620", Backend::Standalone).unwrap();
        let executable = &game.launch.as_ref().unwrap().executable;
        let original = executable.with_file_name("game-original");
        std::fs::rename(executable, &original).unwrap();
        std::os::unix::fs::symlink(original, executable).unwrap();
        assert_eq!(evidence(root.path()), crate::policy::Evidence::Unknown);
    }
}
