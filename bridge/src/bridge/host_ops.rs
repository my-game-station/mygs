//! Host operations forwarded over `control.sock`: downloads, jobs, compatibility and storage.
use super::*;

/// Installing may download a large package or build from source.
pub(super) const EXTENSION_INSTALL: Duration = Duration::from_secs(3700);
/// Checking for updates, rolling back and running an action.
pub(super) const EXTENSION_CHECK: Duration = Duration::from_secs(300);
/// Job list and job actions on the host's download engine.
pub(super) const JOBS_CONTROL: Duration = mss_transport::feature::JOB_CANCEL_TIMEOUT;
/// Copies fields the host checks into its request as they are; a missing one stays out.
pub(super) fn pass_on(p: &Value, request: &mut Value, fields: &[(&str, &str)]) {
    for (from, to) in fields {
        if let Some(value) = p.get(*from) {
            request[*to] = value.clone();
        }
    }
}
/// The extension store and source ops: this device's own host only, each with its own fields.
/// Those that fetch from the network use the install timeout, like `extensions.inspect`.
pub(super) async fn extension_store(op: &str, p: &Value) -> Result<Value> {
    ensure!(
        host(p) == "local",
        "the extension store is on this device only"
    );
    let mut request = serde_json::Map::new();
    let (required, optional): (&[&str], &[&str]) = match op {
        "extensions.sources.add" => (&["url"], &[]),
        "extensions.sources.accept" | "extensions.sources.enable" => (&["source"], &[]),
        "extensions.sources.remove" => (&["source"], &["confirm"]),
        "extensions.sources.refresh" => (&[], &["source"]),
        "extensions.store.choose" => (&["repository", "source"], &[]),
        "extensions.store.inspect" => (&["repository"], &[]),
        "extensions.store.image" => (&["repository", "which"], &[]),
        "extensions.store.about" => (&["repository"], &[]),
        _ => (&[], &[]),
    };
    for key in required {
        request.insert((*key).into(), json!(text(p, key)?));
    }
    for key in optional {
        match (*key, p.get(*key)) {
            ("confirm", Some(v)) if v.is_boolean() => request.insert("confirm".into(), v.clone()),
            (_, Some(v)) if *key != "confirm" && v.is_string() => {
                request.insert((*key).into(), json!(text(p, key)?))
            }
            _ => None,
        };
    }
    if op == "extensions.sources.enable" {
        let enabled = p.get("enabled").and_then(Value::as_bool);
        request.insert(
            "enabled".into(),
            json!(enabled.context("enabled must be true or false")?),
        );
    }
    let slow = matches!(
        op,
        "extensions.sources.add"
            | "extensions.sources.refresh"
            | "extensions.store.inspect"
            | "extensions.store.image"
            | "extensions.store.about"
    );
    let limit = if slow {
        EXTENSION_INSTALL
    } else {
        EXTENSION_CHECK
    };
    let mut request = Value::Object(request);
    if op == "extensions.store.inspect" {
        pass_on(p, &mut request, &[("testReleases", "test_releases")]);
    }
    control_within(request, op, limit).await
}
/// A paired host's download routes: the feature request for a remote `jobs.*`
/// or install operation. The host chooses the folder; only one of its locations can be named.
pub(super) fn remote_jobs_request(op: &str, p: &Value) -> Result<Value> {
    let h = host(p);
    Ok(match op {
        "jobs.list" => {
            let mut body = serde_json::Map::new();
            if let Some(kinds) = p.get("kinds").filter(|v| !v.is_null()) {
                let kinds = kinds
                    .as_array()
                    .filter(|k| k.len() <= 16)
                    .context("kinds must be a list")?;
                ensure!(
                    kinds.iter().all(|kind| kind.as_str().is_some_and(|k| {
                        k == "extension-install"
                            || (!k.is_empty()
                                && k.len() <= 32
                                && k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
                    })),
                    "invalid job kind"
                );
                body.insert("kinds".into(), json!(kinds));
            }
            if let Some(categories) = p.get("categories").filter(|v| !v.is_null()) {
                ensure!(
                    categories.as_array().is_some_and(|c| c.len() <= 16),
                    "categories must be a list"
                );
                let categories: Vec<mygs_downloads::JobCategory> =
                    serde_json::from_value(categories.clone()).context("invalid job category")?;
                body.insert("categories".into(), json!(categories));
            }
            let mut request = json!({"hostId": h, "method": "GET", "path": "/mygs/v1/jobs"});
            if !body.is_empty() {
                request["body"] = Value::Object(body);
            }
            request
        }
        "jobs.pause" | "jobs.resume" | "jobs.cancel" => {
            let id = token(p, "id")?;
            ensure!(
                p.get("accept_file").is_none(),
                "A changed recomp is accepted on its own device only"
            );
            let keep = if op == "jobs.cancel" {
                p.get("keepData")
                    .filter(|v| !v.is_null())
                    .map(|v| v.as_bool().context("keepData must be a boolean"))
                    .transpose()?
            } else {
                None
            };
            let generic = op == "jobs.cancel"
                && uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.hyphenated().to_string() == id);
            let mut request = if generic {
                json!({"hostId": h, "method": "POST", "path": format!("/mygs/v1/jobs/{id}/cancel")})
            } else {
                json!({"hostId": h, "method": "POST", "path": format!("/mygs/v1/jobs/{}", &op[5..]), "body": {"id": id}})
            };
            if let Some(keep) = keep {
                request["body"]["keepData"] = json!(keep);
            }
            request
        }
        "store.install" => {
            let mut body = json!({"store": store_id(p)?, "id": token(p, "game")?});
            if p.get("location").is_some_and(|v| !v.is_null()) {
                body["location"] = json!(text(p, "location")?);
            }
            json!({"hostId": h, "method": "POST", "path": "/mygs/v1/jobs/install", "body": body})
        }
        "store.uninstall" => {
            json!({"hostId": h, "method": "POST", "path": "/mygs/v1/jobs/uninstall",
            "body": {"store": store_id(p)?, "id": token(p, "game")?}})
        }
        _ => bail!("Manage downloads on their host"),
    })
}
pub(super) async fn jobs_dispatch(op: &str, p: &Value) -> Result<Value> {
    if host(p) != "local" {
        let request = remote_jobs_request(op, p)?;
        let reply = feature(&request).await;
        let generic = request["path"]
            .as_str()
            .is_some_and(|path| path.starts_with("/mygs/v1/jobs"));
        if generic
            && reply
                .as_ref()
                .err()
                .and_then(|e| e.downcast_ref::<TypedError>())
                .is_some_and(|error| error.code == "not-found")
        {
            let fallback = if op == "jobs.list" {
                json!({"hostId": host(p), "method": "GET", "path": "/mygs/v1/jobs"})
            } else {
                json!({"hostId": host(p), "method": "POST", "path": "/mygs/v1/jobs/cancel",
                    "body": {"id": p["id"], "keepData": p["keepData"].as_bool().unwrap_or(false)}})
            };
            return feature(&fallback).await;
        }
        return reply;
    }
    let mut request = p.clone();
    request
        .as_object_mut()
        .context("object required")?
        .remove("hostId");
    control_within(request, op, JOBS_CONTROL).await
}
/// Emulators of this device (`hostId` absent or `local`) or, read only, of a paired host.
pub(super) async fn extensions_list(p: &Value) -> Result<Value> {
    if host(p) == "local" {
        let reply = control(json!({}), "extensions.list").await?;
        return Ok(json!({"hostId": "local", "extensions": reply["extensions"]}));
    }
    let reply =
        feature(&json!({"hostId": host(p), "method": "GET", "path": "/mygs/v1/extensions"}))
            .await?;
    Ok(json!({"hostId": host(p), "extensions": reply["extensions"]}))
}

pub(super) static STARTING_GAME: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub(super) struct DownloadLaunchHold;
impl Drop for DownloadLaunchHold {
    fn drop(&mut self) {
        STARTING_GAME.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}
/// One game start at a time. The host's scheduler holds downloads: a local launch waits on
/// the host itself; a receiver or Cloud action (`checkpoint`) asks the host to hold them.
pub(super) async fn hold_downloads_for_launch(checkpoint: bool) -> Result<DownloadLaunchHold> {
    ensure!(
        STARTING_GAME
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst
            )
            .is_ok(),
        "Another game is starting"
    );
    let hold = DownloadLaunchHold;
    // Without a host there are no downloads to hold.
    if checkpoint && runtime()?.join("control.sock").try_exists()? {
        control_within(
            json!({"gaming": true, "wait": true}),
            "downloads.activity",
            Duration::from_secs(30),
        )
        .await?;
    }
    Ok(hold)
}
pub(super) static STEAM_HELPER: OnceLock<PathBuf> = OnceLock::new();
pub fn configure_steam_helper(path: PathBuf) {
    let _ = STEAM_HELPER.set(path);
}
pub(crate) fn steam_helper() -> Option<&'static PathBuf> {
    STEAM_HELPER.get()
}
/// The helper in `libexec/` beside the app, else in the bundle's `resources` (Tauri only).
pub(crate) fn helper_path(
    app_dir: &Path,
    resources: Option<&Path>,
    libexec: &str,
    bundled: &str,
) -> Option<PathBuf> {
    let local = app_dir.join("libexec").join(libexec);
    if local.is_file() {
        return Some(local);
    }
    resources
        .map(|resources| resources.join(bundled))
        .filter(|path| path.is_file())
}
/// Records the helpers for the host's start and for diagnostics. A helper not found passes
/// nothing, and the host uses the one beside `myhost`.
pub fn configure_helpers(app_dir: &Path, resources: Option<&Path>) {
    let legendary = helper_path(app_dir, resources, "legendary", "epic/legendary");
    let steam = helper_path(
        app_dir,
        resources,
        "mygs-steam-helper",
        "steam/mygs-steam-helper",
    );
    let libexec = app_dir.join("libexec");
    crate::diagnostics::configure_runtime(
        steam
            .as_deref()
            .unwrap_or(&libexec.join("mygs-steam-helper")),
        legendary.as_deref().unwrap_or(&libexec.join("legendary")),
    );
    if let Some(path) = legendary {
        configure_epic_helper(path);
    }
    if let Some(path) = steam {
        configure_steam_helper(path);
    }
}
/// How long a forwarded store operation may take on the host.
pub(super) fn forward_timeout(op: &str) -> Duration {
    Duration::from_secs(
        // A sign-in step can wait on the store (Epic answers a poll after up to 30 s), and
        // a sync or an import reads the whole library.
        if matches!(
            op,
            "store.sign-in"
                | "store.sync"
                | "store.import"
                | "compatibility.storage"
                | "compatibility.storage.remove"
        ) {
            120
        } else {
            30
        },
    )
}
/// Steam, Epic, compatibility tools and downloads run in the host. Send
/// `{type: op, ...payload}` over `control.sock` and return the host's reply or error text
/// unchanged. Starts the host when it is not running, like management operations.
pub(crate) async fn forward(op: &str, p: &Value) -> Result<Value> {
    if !runtime()?.join("control.sock").try_exists()? {
        start_backend().await?;
    }
    control_within(p.clone(), op, forward_timeout(op))
        .await?
        .get("result")
        .cloned()
        .context("Host reply is incomplete")
}
/// Tells the host every 5 s whether this device plays, so its downloads stay held during a
/// stream (the host's stamp expires after 30 s). Errors are ignored and not logged: the next
/// report comes 5 s later.
pub async fn activity_watch() {
    activity_loop(async || {
        let _ = downloads_dispatch("downloads.activity", &json!({"gaming": false})).await;
    })
    .await;
}

async fn activity_loop(mut report: impl AsyncFnMut()) {
    let mut interval = tokio::time::interval(Duration::from_secs(5));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        report().await;
    }
}

#[tokio::test(start_paused = true)]
async fn activity_reports_immediately_then_every_five_seconds() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let start = tokio::time::Instant::now();
    let task = tokio::spawn(activity_loop(async move || {
        tx.send(start.elapsed()).unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
    }));
    for seconds in [0, 5, 10] {
        assert_eq!(rx.recv().await, Some(Duration::from_secs(seconds)));
    }
    task.abort();
}
pub(super) async fn downloads_dispatch(op: &str, p: &Value) -> Result<Value> {
    ensure!(host(p) == "local", "Manage downloads on their host");
    if op == "downloads.activity" {
        let receiver = p["gaming"]
            .as_bool()
            .context("Gaming activity must be a boolean")?;
        let gaming = STARTING_GAME.load(std::sync::atomic::Ordering::SeqCst)
            || receiver
            || receiver_active();
        // The host adds its own local and streamed games.
        return match control_within(json!({"gaming": gaming}), op, Duration::from_secs(3)).await {
            Ok(_) => Ok(json!({"ok":true})),
            Err(_) if runtime().is_ok_and(|path| !path.join("control.sock").exists()) => {
                Ok(json!({"ok":true}))
            }
            Err(_) => Ok(json!({"ok":true,"activity_pending":true})),
        };
    }
    bail!("Unknown downloads action")
}

/// Save custom executables under the config lock and preserve the registry-owned defaults.
/// The runtime default changes through `settings.set`, which pins existing games first.
pub(crate) fn save_config_keeping_default(
    root: &std::path::Path,
    config: mygs_runners::CompatibilityConfig,
) -> Result<mygs_runners::CompatibilityConfig> {
    mygs_runners::update_compatibility_config(root, |current| {
        let kept = (
            current.default_runner,
            std::mem::take(&mut current.family),
            std::mem::take(&mut current.version),
            std::mem::take(&mut current.perf),
        );
        *current = config;
        (
            current.default_runner,
            current.family,
            current.version,
            current.perf,
        ) = kept;
        Ok(())
    })
}

pub(super) async fn compatibility_config() -> Result<Value> {
    let root = mygs_runners::CompatibilityConfig::root_from_home()?;
    let config = mygs_runners::CompatibilityConfig::load(&root)?;
    let catalogue = config.catalogue()?;
    let mut value = serde_json::to_value(&config)?;
    value["resolvedRuntime"] = serde_json::to_value(config.resolve(&catalogue).ok().flatten())?;
    value["configured"] = json!(root.join("compatibility.json").is_file());
    Ok(value)
}
pub(super) async fn compatibility_dispatch(op: &str, p: &Value) -> Result<Value> {
    if op.starts_with("compatibility.environment.") {
        return management_operation(op, p).await;
    }
    ensure!(
        host(p) == "local",
        "Manage compatibility tools on their host"
    );
    static WRITES: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    let _write = if matches!(
        op,
        "compatibility.config.save" | "compatibility.game.save" | "compatibility.game.keep-runtime"
    ) {
        Some(WRITES.get_or_init(Default::default).lock().await)
    } else {
        None
    };
    let root = mygs_runners::CompatibilityConfig::root_from_home()?;
    match op {
        "compatibility.config.get" => compatibility_config().await,
        "compatibility.config.save" => {
            let config: mygs_runners::CompatibilityConfig =
                serde_json::from_value(p["config"].clone())?;
            save_config_keeping_default(&root, config)?;
            compatibility_config().await
        }
        "compatibility.runners" => {
            let config = mygs_runners::CompatibilityConfig::load(&root)?;
            let mut runners = serde_json::to_value(config.catalogue()?)?;
            for runner in runners.as_array_mut().unwrap() {
                runner["ownership"] = json!(if runner["managed"] == true {
                    "managed"
                } else if runner["path"].as_str().unwrap_or("").contains("Steam")
                    || runner["path"].as_str().unwrap_or("").contains(".steam")
                {
                    "steam"
                } else {
                    "system"
                });
            }
            Ok(json!({"runners":runners, "families": mygs_runners::families()}))
        }
        "compatibility.components.remove"
        | "compatibility.storage"
        | "compatibility.storage.remove" => forward(op, p).await,
        "compatibility.game.get" => {
            let settings = mygs_runners::game_settings(&root, token(p, "gameId")?)?;
            let config = settings.effective_runtime(&root)?;
            let retain_source_runtime = settings.runtime.is_none();
            let mut value = serde_json::to_value(settings)?;
            let catalogue = config.catalogue()?;
            value["effectiveRuntime"] =
                serde_json::to_value(config.resolve(&catalogue).ok().flatten())?;
            let mut steam_environment = optional_steam_preparation(p).await;
            if retain_source_runtime
                && let Some(retained) = retained_steam_runtime(&config, &steam_environment)
            {
                steam_environment["runtime"] = serde_json::to_value(retained)?;
            }
            value["steamEnvironment"] = steam_environment;
            Ok(value)
        }
        "compatibility.game.save" => {
            let fields = p.get("fields");
            if p["settings"].get("play").is_some()
                || fields
                    .and_then(Value::as_array)
                    .is_some_and(|fields| fields.iter().any(|field| field == "play"))
            {
                return Err(TypedError {
                    category: "internal".into(),
                    code: mygs_store_contract::codes::VALUE_INVALID.into(),
                    message: "Display overrides must be changed through settings".into(),
                    choice: None,
                    take_over: None,
                }
                .into());
            }
            let settings: mygs_runners::GameSettings =
                serde_json::from_value(p["settings"].clone())?;
            let saved = crate::game_options::save(&root, token(p, "gameId")?, settings, fields)?;
            Ok(serde_json::to_value(saved)?)
        }
        "compatibility.game.keep-runtime" => {
            let id = token(p, "gameId")?;
            let settings = crate::game_options::keep_runtime(&root, id, token(p, "runnerId")?)?;
            let _ = control(json!({"wait":true}), "reload-library").await;
            Ok(serde_json::to_value(settings)?)
        }
        op if op.starts_with("compatibility.runtime-") => forward(op, p).await,
        _ => bail!("Unknown compatibility action"),
    }
}

/// Forward game location requests to the local host.
pub(super) async fn storage_dispatch(op: &str, p: &Value) -> Result<Value> {
    ensure!(
        host(p) == "local",
        "Game locations are managed on their host"
    );
    let field = match op {
        "locations.list" | "locations.sources" | "locations.copies" => None,
        "locations.add" | "locations.remove" | "locations.set-default" => Some("path"),
        "locations.remove-copy" => {
            let request = json!({"setup": text(p, "setup")?, "copy": text(p, "copy")?});
            return control_within(request, op, Duration::from_secs(30)).await;
        }
        "locations.set-source" => {
            // A null path resets the source to the default location.
            let path = match p.get("path") {
                None | Some(Value::Null) => Value::Null,
                Some(_) => json!(text(p, "path")?),
            };
            let request = json!({"source": text(p, "source")?, "path": path});
            return control_within(request, op, Duration::from_secs(30)).await;
        }
        _ => bail!("Unknown storage action"),
    };
    let mut request = json!({});
    if let Some(field) = field {
        request[field] = json!(text(p, field)?);
    }
    control_within(request, op, Duration::from_secs(30)).await
}

#[cfg(test)]
mod helper_tests {
    use super::helper_path;

    #[test]
    fn helpers_prefer_libexec_beside_the_app_then_the_bundle() {
        let app = tempfile::tempdir().unwrap();
        let resources = app.path().join("resources");
        let environment = |bundle| {
            let epic = helper_path(app.path(), bundle, "legendary", "epic/legendary");
            let steam = helper_path(
                app.path(),
                bundle,
                "mygs-steam-helper",
                "steam/mygs-steam-helper",
            );
            crate::host_service::launch_env(app.path(), epic.as_deref(), steam.as_deref())
        };
        assert_eq!(environment(None), environment(Some(resources.as_path())));
        let local = app.path().join("libexec");
        for (tool, bundled) in [
            ("legendary", "epic/legendary"),
            ("mygs-steam-helper", "steam/mygs-steam-helper"),
        ] {
            let find = || helper_path(app.path(), Some(&resources), tool, bundled);
            assert_eq!(find(), None);
            let file = resources.join(bundled);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "").unwrap();
            assert_eq!(find(), Some(file));
            std::fs::create_dir_all(&local).unwrap();
            std::fs::write(local.join(tool), "").unwrap();
            assert_eq!(find(), Some(local.join(tool)));
        }
        assert_eq!(environment(None), environment(Some(resources.as_path())));
    }
}
