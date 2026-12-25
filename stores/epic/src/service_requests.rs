//! The Epic service's request boundary: every UI operation, its job spec and the game's
//! stored settings.
use super::*;

impl EpicService {
    /// The device code sign-in's session, redeemed by MyGS itself: the tail of
    /// `login` (an old account replaced, the vault and metadata, installed games only).
    pub(crate) async fn connect(&self, user: &Value) -> Result<Value> {
        self.initialize().await?;
        self.clear_transfer_sessions()?;
        let _guard = self.0.account_operation.lock().await;
        ensure!(
            self.status()?["authenticated"] != true,
            // The store contract code already-signed-in depends on this text (contract.rs `classify`).
            "An Epic account is already connected. Sign out before connecting a different account"
        );
        if self.0.accounts.metadata()?.is_some() {
            self.0.accounts.forget().await?;
        }
        self.0.accounts.keep(user).await?;
        let status = self.status()?;
        ensure!(
            status["authenticated"] == true,
            // The store contract code signin-rejected depends on this text (contract.rs `classify`).
            "Epic sign in did not complete. Request a new authorization code and retry"
        );
        self.keep_installed_only()?;
        Ok(status)
    }

    /// Public UI boundary. Launch recipes remain on the host and are available
    /// only through `launch_recipe`, because they can contain exchange tokens.
    pub async fn request(&self, operation: &str, payload: Value) -> Result<Value> {
        self.initialize().await?;
        let op = operation.strip_prefix("epic.").unwrap_or(operation);
        match op {
            "status" | "account_status" => self.status(),
            "login-url" | "login_url" => Ok(json!({"url": LOGIN_URL})),
            "login" => {
                ensure!(
                    self.status()?["authenticated"] != true,
                    // The store contract code already-signed-in depends on this text (contract.rs `classify`).
                    "An Epic account is already connected. Sign out before connecting a different account"
                );
                let code = pasted_code(
                    payload
                        .get("code")
                        .and_then(Value::as_str)
                        // The store contract code signin-rejected depends on this text (contract.rs `classify`).
                        .context("Paste the Epic authorization code")?,
                )?;
                let code = code.as_str();
                self.clear_transfer_sessions()?;
                let _guard = self.0.account_operation.lock().await;
                ensure!(
                    self.status()?["authenticated"] != true,
                    // The store contract code already-signed-in depends on this text (contract.rs `classify`).
                    "An Epic account is already connected. Sign out before connecting a different account"
                );
                let state = self.0.root.join("legendary");
                let run = self.0.accounts.run_config(&state, None)?;
                process::run(ProcessRequest {
                    executable: &self.helper()?,
                    config_dir: &state,
                    run_dir: Some(run.path()),
                    args: &["auth".into(), "--disable-webview".into()],
                    stdin: Some(code),
                    timeout: Duration::from_secs(90),
                    cancel: None,
                    progress: None,
                    capture_json: false,
                })
                .await?;
                // Reconnecting an expired account replaces it, even with another account.
                if self.0.accounts.metadata()?.is_some() {
                    self.0.accounts.forget().await?;
                }
                self.0.accounts.finish(&run).await?;
                drop(run);
                let status = self.status()?;
                ensure!(
                    status["authenticated"] == true,
                    // The store contract code signin-rejected depends on this text (contract.rs `classify`).
                    "Epic sign in did not complete. Request a new authorization code and retry"
                );
                // Catalog ownership belongs to the session which fetched it.
                // A fresh login requires a fresh sync, including account switches.
                self.keep_installed_only()?;
                Ok(status)
            }
            "logout" => {
                self.clear_transfer_sessions()?;
                let _guard = self.0.account_operation.lock().await;
                // Local sign out works without the executable: the vault item and metadata,
                // then any token file a crash left. Installed games stay manageable.
                self.keep_installed_only()?;
                self.0.accounts.forget().await?;
                match std::fs::remove_file(self.0.root.join("legendary/user.json")) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => bail!("Could not remove the local Epic session"),
                }
                self.status()
            }
            "library" => {
                let mut library = discover_cached_library(&self.0.root)?;
                for game in &mut library.games {
                    game.cloud_saves = crate::cloud::has_cloud_saves(&self.0.root, &game.app_name);
                }
                Ok(serde_json::to_value(library)?)
            }
            "sync" => {
                self.0.stopping.store(false, Ordering::Relaxed);
                let _guard = self.0.account_operation.lock().await;
                // Legendary's cached metadata serves games whose version did not change; a
                // full refresh refetches metadata for every game once a day.
                let now = unix_now();
                let force = forced_refresh_due(&self.0.root, now);
                let mut args = vec!["list-games", "--json"];
                if force {
                    args.push("--force-refresh");
                }
                let owned = self.json_command(&args).await?;
                if force {
                    remember_forced_refresh(&self.0.root, now);
                }
                let installed = self.json_command(&["list-installed", "--json"]).await?;
                let mut library = merge_library(&owned, &installed)?;
                self.adopt_installed(&mut library, &installed)?;
                // ponytail: the new build's whole download size; Legendary reports the
                // smaller update delta only while installing. A few games are asked at once.
                let updates: Vec<(usize, String)> = library
                    .games
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| {
                        g.installed
                            && g.available_version.is_some()
                            && g.available_version != g.version
                    })
                    .map(|(index, g)| (index, g.app_name.clone()))
                    .collect();
                for (index, size) in self.update_sizes(updates).await {
                    library.games[index].update_size = size;
                }
                write_json(&self.0.root.join("library.json"), &library)?;
                drop(_guard);
                crate::umu::refresh(&self.0.root).await;
                self.queue_automatic_updates().await?;
                Ok(serde_json::to_value(library)?)
            }
            "install" | "update" | "repair" | "uninstall" => {
                let app_name = app_name(&payload)?;
                let game = self.game(&app_name)?;
                if op == "update"
                    && let Some(sink) = self.0.jobs.get()
                    && let Some(record) = sink.records("epic").into_iter().find(|r| {
                        !r.phase.finished()
                            && r.payload["app_name"] == app_name.as_str()
                            && r.payload["kind"] == "update"
                    })
                {
                    sink.resume(&record.id)?;
                    return Ok(serde_json::to_value(download_job(&record))?);
                }
                let spec = self.job_spec(op, game, &payload)?;
                self.0.stopping.store(false, Ordering::Relaxed);
                let job = self.submit(spec)?;
                Ok(serde_json::to_value(job)?)
            }
            // The list, pause, resume and cancel act on the host's job registry.
            "settings.get" | "settings_get" | "settings" => {
                Ok(serde_json::to_value(self.settings(&app_name(&payload)?)?)?)
            }
            "settings.save" | "settings_save" | "set_settings" => {
                let app = app_name(&payload)?;
                self.game(&app)?;
                let settings: RuntimeSettings = serde_json::from_value(
                    payload
                        .get("settings")
                        .cloned()
                        .context("Provide Epic runtime settings")?,
                )
                .map_err(|_| anyhow::anyhow!("Invalid Epic runtime settings"))?;
                validate_settings(&settings)?;
                let _guard = self.0.config_operation.lock().await;
                let explicit_runtime = payload.get("settings").is_some_and(|value| {
                    value.get("runner").is_some() || value.get("runner_path").is_some()
                });
                if explicit_runtime {
                    let id = epic_game_id(&app);
                    let mut runtime = chosen_runtime(settings.runner, settings.runner_path.clone());
                    runtime.umu_executable =
                        mygs_runners::CompatibilityConfig::load(self.shared_root())?.umu_executable;
                    mygs_runners::update_game_settings(self.shared_root(), &id, |current| {
                        current.runtime = Some(runtime);
                        Ok(())
                    })?;
                }
                let mut all: BTreeMap<String, Value> =
                    read_json(&self.0.root.join("settings.json"))?.unwrap_or_default();
                let mut stored = serde_json::to_value(&settings)?;
                stored.as_object_mut().unwrap().remove("runner");
                stored.as_object_mut().unwrap().remove("runner_path");
                all.insert(app, stored);
                self.publish_references(&self.private_config()?, &all, || {
                    write_json(&self.0.root.join("settings.json"), &all)
                })?;
                Ok(serde_json::to_value(settings)?)
            }
            // The per-game language only (the settings registry), other fields kept.
            "settings.language" => {
                let app = app_name(&payload)?;
                self.game(&app)?;
                let _guard = self.0.config_operation.lock().await;
                let mut all: BTreeMap<String, Value> =
                    read_json(&self.0.root.join("settings.json"))?.unwrap_or_default();
                let mut stored = all.remove(&app).unwrap_or_else(|| json!({}));
                let fields = stored
                    .as_object_mut()
                    .context("Invalid Epic game settings")?;
                match payload.get("language") {
                    None | Some(Value::Null) => fields.remove("language"),
                    Some(language) => fields.insert("language".into(), language.clone()),
                };
                let settings: RuntimeSettings = serde_json::from_value(stored.clone())
                    .map_err(|_| anyhow::anyhow!("Invalid Epic runtime settings"))?;
                validate_settings(&settings)?;
                all.insert(app, stored);
                self.publish_references(&self.private_config()?, &all, || {
                    write_json(&self.0.root.join("settings.json"), &all)
                })?;
                Ok(json!({"language": settings.language}))
            }
            "config.get" | "config_get" | "config" => Ok(serde_json::to_value(self.config()?)?),
            "config.save" | "config_save" | "set_config" => {
                let fields = payload
                    .get("config")
                    .unwrap_or(&payload)
                    .as_object()
                    .context("Invalid Epic configuration")?;
                let mut merged = serde_json::to_value(self.private_config()?)?;
                merged.as_object_mut().unwrap().extend(fields.clone());
                let mut config: EpicConfig =
                    serde_json::from_value(merged).context("Invalid Epic configuration")?;
                if self.0.bundled {
                    config.legendary_executable = None;
                }
                if let Some(path) = config
                    .legendary_executable
                    .as_ref()
                    .filter(|_| fields.contains_key("legendaryExecutable"))
                {
                    absolute(path, "Legendary executable")?;
                    process::executable(path)?;
                }
                if let Some(path) = config
                    .umu_executable
                    .as_ref()
                    .filter(|_| fields.contains_key("umuExecutable"))
                {
                    absolute(path, "UMU executable")?;
                    process::executable(path)?;
                }
                if let Some(path) = &config.download_directory {
                    absolute(path, "Download directory")?;
                }
                ensure!(
                    config.custom_runner_paths.len() <= 64,
                    "Too many custom runtime paths"
                );
                for path in &config.custom_runner_paths {
                    absolute(path, "Custom runtime")?;
                }
                let _guard = self.0.config_operation.lock().await;
                let fields = payload.get("config").unwrap_or(&payload);
                if ["defaultRunner", "customRunnerPaths", "umuExecutable"]
                    .iter()
                    .any(|key| fields.get(key).is_some())
                {
                    mygs_runners::update_compatibility_config(self.shared_root(), |shared| {
                        if fields.get("defaultRunner").is_some()
                            && shared.default_runner != config.default_runner
                        {
                            shared.default_runner = config.default_runner;
                            shared.family = if config.default_runner == RunnerKind::Proton {
                                mygs_runners::default_family().id.clone()
                            } else {
                                "wine".into()
                            };
                            shared.version = "latest".into();
                        }
                        if fields.get("customRunnerPaths").is_some() {
                            shared.custom_runner_paths = config.custom_runner_paths.clone();
                        }
                        if fields.get("umuExecutable").is_some() {
                            shared.umu_executable = config.umu_executable.clone();
                        }
                        Ok(())
                    })?;
                }
                let all: BTreeMap<String, Value> =
                    read_json(&self.0.root.join("settings.json"))?.unwrap_or_default();
                self.publish_references(&config, &all, || {
                    write_json(&self.0.root.join("config.json"), &config)
                })?;
                Ok(serde_json::to_value(config)?)
            }
            "runners" => Ok(json!({"runners": self.runners()?})),
            _ => bail!("Unknown Epic operation"),
        }
    }

    /// The job an `install`, `update`, `repair` or `uninstall` request asks for, checked
    /// against the cached `game`. Nothing is queued.
    pub(crate) fn job_spec(&self, op: &str, game: EpicGame, payload: &Value) -> Result<JobSpec> {
        if !matches!(op, "install" | "import") {
            // The store contract code not-installed depends on this text (contract.rs `classify`).
            ensure!(game.installed, "This Epic game is not installed");
        }
        if let Some(owner) = game.owner.as_ref().filter(|_| op != "uninstall") {
            // The store contract code signin-required depends on this text (contract.rs `classify`).
            bail!("Owned by {owner}. Sign in with that Epic account to {op} it");
        }
        let install_dir = field(payload, "install_dir", "installDir")
            .and_then(Value::as_str)
            .map(PathBuf::from);
        if let Some(dir) = &install_dir {
            absolute(dir, "Installation directory")?;
        }
        let platform = payload
            .get("platform")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(p) = &platform {
            ensure!(
                matches!(p.as_str(), "Windows" | "Linux" | "Mac"),
                // The store contract code platform-unavailable depends on this text (contract.rs `classify`).
                "Unsupported Epic game platform"
            );
            ensure!(
                op != "install" || p != "Linux" || game.platforms.iter().any(|b| b == "Linux"),
                // The store contract code platform-unavailable depends on this text (contract.rs `classify`).
                "This Epic game has no Linux build"
            );
        }
        Ok(JobSpec {
            app_name: game.app_name,
            kind: op.into(),
            install_dir,
            platform,
            target_version: game.available_version,
            automatic: false,
        })
    }

    /// The folder a new install goes under: the chosen one, the configured download folder,
    /// or `~/Games/MyGS/<GAMES_FOLDER>` (the host always writes the download folder first).
    pub(crate) fn install_base(&self, chosen: Option<PathBuf>) -> Result<PathBuf> {
        let dir = chosen
            .or(self.private_config()?.download_directory)
            .unwrap_or(home()?.join("Games/MyGS").join(crate::GAMES_FOLDER));
        absolute(&dir, "Installation directory")?;
        Ok(dir)
    }

    pub(crate) fn game(&self, app: &str) -> Result<EpicGame> {
        valid_app(app)?;
        discover_cached_library(&self.0.root)?
            .games
            .into_iter()
            .find(|g| g.app_name == app)
            // The store contract code game-unknown depends on this text (contract.rs `classify`).
            .context("Epic game is not in the synced library. Sync your Epic library first")
    }

    pub(super) fn settings(&self, app: &str) -> Result<RuntimeSettings> {
        valid_app(app)?;
        let all: BTreeMap<String, RuntimeSettings> =
            read_json(&self.0.root.join("settings.json"))?.unwrap_or_default();
        let native = self.game(app).is_ok_and(|g| g.platform == "Linux");
        Ok(all.get(app).cloned().unwrap_or(RuntimeSettings {
            runner: if native {
                RunnerKind::Native
            } else {
                RuntimeSettings::default().runner
            },
            ..RuntimeSettings::default()
        }))
    }
}

/// How many `legendary info` update checks a sync runs at once.
const UPDATE_CHECKS_AT_ONCE: usize = 4;
/// A sync refreshes every game's metadata at least this often (seconds).
const FORCED_REFRESH_EVERY: u64 = 24 * 60 * 60;
/// When the last forced metadata refresh ran (`{"forced_at": <unix seconds>}`).
const SYNC_STATE: &str = "sync-state.json";

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// No forced refresh is known in the last day (or the clock went back).
pub(crate) fn forced_refresh_due(root: &std::path::Path, now: u64) -> bool {
    let state: Option<Value> = read_json(&root.join(SYNC_STATE)).ok().flatten();
    match state.and_then(|state| state.get("forced_at")?.as_u64()) {
        Some(at) => at > now || now - at >= FORCED_REFRESH_EVERY,
        None => true,
    }
}

fn remember_forced_refresh(root: &std::path::Path, now: u64) {
    if let Err(error) = write_json(&root.join(SYNC_STATE), &json!({"forced_at": now})) {
        mygs_library::log::line("epic", &format!("Sync state not saved: {error}"));
    }
}

impl EpicService {
    /// Each game's update download size (`legendary info`), `UPDATE_CHECKS_AT_ONCE` at a
    /// time; a check that fails leaves its size unknown.
    async fn update_sizes(&self, games: Vec<(usize, String)>) -> Vec<(usize, Option<u64>)> {
        let limit = Arc::new(tokio::sync::Semaphore::new(UPDATE_CHECKS_AT_ONCE));
        let mut checks = tokio::task::JoinSet::new();
        for (index, app) in games {
            let (service, limit) = (self.clone(), limit.clone());
            checks.spawn(async move {
                let _turn = limit.acquire_owned().await;
                let size = service
                    .json_command(&["info", &app, "--json"])
                    .await
                    .ok()
                    .and_then(|info| info.pointer("/manifest/download_size")?.as_u64());
                (index, size)
            });
        }
        let mut sizes = Vec::new();
        while let Some(result) = checks.join_next().await {
            if let Ok(size) = result {
                sizes.push(size);
            }
        }
        sizes
    }
}

/// The code from what the owner pasted: the bare code, or the JSON Epic's redirect page
/// shows with its `authorizationCode`. Errors never echo the text.
pub(crate) fn pasted_code(raw: &str) -> Result<String> {
    let raw = raw.trim();
    ensure!(
        !raw.is_empty() && raw.len() <= 4096 && !raw.contains('\0'),
        // The store contract code signin-rejected depends on this text (contract.rs `classify`).
        "Paste a valid Epic authorization code"
    );
    // Support the JSON Epic returns, without persisting it or
    // putting the code in process arguments or diagnostics.
    let decoded: Value;
    let code = if raw.starts_with('{') {
        decoded = serde_json::from_str(raw)
            .map_err(|_| anyhow::anyhow!("Paste the authorizationCode value from Epic"))?;
        decoded
            .get("authorizationCode")
            .and_then(Value::as_str)
            .context("The Epic response has no authorizationCode")?
    } else {
        raw.trim_matches('"')
    };
    // A pretty-printed JSON may span lines; the code itself never does.
    ensure!(
        !code.trim().is_empty() && !code.contains(['\n', '\r', '\0']),
        // The store contract code signin-rejected depends on this text (contract.rs `classify`).
        "Paste a valid Epic authorization code"
    );
    Ok(code.to_owned())
}
