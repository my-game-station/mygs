//! Epic launch recipes: the runner, its compatibility settings and the anti-cheat runtimes.
use super::*;

/// Ends a launch's blocking steps: the launch was given up (`launch` is dropped with it), or the
/// host's preparation deadline passed. One for all steps: a step with a later deadline would
/// change the setup back to the tool that an earlier step stopped waiting to replace.
fn given_up(launch: &Arc<()>) -> impl Fn() -> bool + Clone + Send + use<> {
    let launch = Arc::downgrade(launch);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
    move || launch.strong_count() == 0 || std::time::Instant::now() >= deadline
}

impl EpicService {
    pub(super) fn shared_root(&self) -> &Path {
        self.0.root.parent().unwrap_or(&self.0.root)
    }

    pub fn runners(&self) -> Result<Vec<Runner>> {
        mygs_runners::CompatibilityConfig::load(self.shared_root())?.catalogue()
    }

    pub(super) fn launch_compatibility(
        &self,
        app: &str,
    ) -> Result<(
        mygs_runners::GameSettings,
        mygs_runners::CompatibilityConfig,
    )> {
        let root = self.shared_root();
        let game = mygs_runners::game_settings(root, &epic_game_id(app))?;
        game.validate()?;
        let runtime = match game.runtime.clone() {
            Some(runtime) => runtime,
            None => game.effective_runtime(root)?,
        };
        runtime.validate()?;
        Ok((game, runtime))
    }

    /// Prepare Epic authentication and runtime settings without starting the
    /// game. The host retains supervision of the actual game process.
    pub async fn launch_recipe(&self, app: &str) -> Result<LaunchRecipe> {
        self.launch_recipe_attempt(app, None).await
    }

    /// Apply a validated installed runner to one launch without changing game settings.
    pub async fn launch_recipe_attempt(
        &self,
        app: &str,
        runtime_runner_id: Option<&str>,
    ) -> Result<LaunchRecipe> {
        self.launch_recipe_for(app, runtime_runner_id, None).await
    }

    /// `launch_action` is none or `epic-play-offline`.
    pub async fn launch_recipe_for(
        &self,
        app: &str,
        runtime_runner_id: Option<&str>,
        launch_action: Option<&str>,
    ) -> Result<LaunchRecipe> {
        self.prepare()?;
        let _installation = read_installation(&self.0.root, app)?;
        let game = self.game(app)?;
        if !game.installed {
            return Err(not_installed().into());
        }
        validate_installation(
            &self.0.root,
            app,
            game.install_path
                .as_deref()
                .ok_or_else(installation_not_ready)?,
        )?;
        let mut settings = self.settings(app)?;
        let running = Arc::new(());
        let stopped = given_up(&running);
        if runtime_runner_id.is_none()
            && game.platform != "Linux"
            && let Ok(shared_game) =
                mygs_runners::game_settings(self.shared_root(), &epic_game_id(app))
            && let Some(environment) = shared_game.environment_id
        {
            // It may copy the whole Windows setup, or wait for another launch that does.
            let (root, game, stopped) = (
                self.shared_root().to_path_buf(),
                epic_game_id(app),
                stopped.clone(),
            );
            let store = mygs_runners::EnvironmentStore::with_config_root(root.clone())?;
            tokio::task::spawn_blocking(move || {
                mygs_runners::move_before_launch(&root, &store, &game, &environment, &stopped);
            })
            .await?;
        }
        let (shared_game, shared) = self.launch_compatibility(app)?;
        ensure!(
            runtime_runner_id.is_none() || game.platform != "Linux",
            "Runtime retry requires a Windows game"
        );
        let shared = mygs_runners::with_attempt_runner(shared, runtime_runner_id)?;
        let selected_runner = if game.platform == "Linux" {
            settings.runner = RunnerKind::Native;
            settings.runner_path = None;
            None
        } else {
            settings.runner = shared.default_runner;
            let runner = shared.resolve(&shared.catalogue()?)?;
            settings.runner_path = runner.as_ref().map(|r| r.path.clone());
            runner
        };
        let owner_env = shared_game.environment();
        settings.extra_args.extend(shared_game.extra_args);
        mygs_library::log::stage("prepare.compatibility-tools", "store=epic");
        validate_settings(&settings)?;
        let mut offline = crate::play::offline_requested(launch_action, game.can_run_offline)?;
        if let Some(owner) = game.owner.clone().filter(|_| !offline) {
            return Err(EpicAccountRequired { owner }.into());
        }
        let mut args: Vec<String> = vec![
            "launch".into(),
            app.into(),
            "--json".into(),
            "--no-wine".into(),
        ];
        if let Some(language) = &settings.language {
            args.extend(["--language".into(), language.clone()]);
        }
        let launch = |offline: bool| {
            let mut args = args.clone();
            if offline {
                args.push("--offline".into());
            }
            self.command(args, None, true)
        };
        let mut result = launch(offline).await;
        if !offline && let Err(error) = result {
            result = match crate::play::after_online_failure(error, game.can_run_offline) {
                crate::play::Next::RetryOffline => {
                    mygs_library::log::stage(
                        "prepare.legendary-launch",
                        "store=epic result=offline",
                    );
                    offline = true;
                    launch(true).await
                }
                crate::play::Next::Fail(error) => Err(error),
            };
        }
        mygs_library::log::stage(
            "prepare.legendary-launch",
            if result.is_ok() {
                "store=epic result=ready"
            } else {
                "store=epic result=failed"
            },
        );
        let bytes = result?;
        let output: Value = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("Legendary returned invalid launch information"))?;
        let dir = PathBuf::from(
            output
                .get("game_directory")
                .and_then(Value::as_str)
                .context("Legendary omitted the game directory")?,
        );
        absolute(&dir, "Game directory")?;
        let executable = output
            .get("game_executable")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .context("Legendary omitted the game executable")?;
        ensure!(!executable.contains('\0'), "Invalid game executable");
        let game_executable = dir.join(executable);
        let cwd = output
            .get("working_directory")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.clone());
        absolute(&cwd, "Game working directory")?;
        ensure!(
            string_array(&output, "launch_command")?.is_empty(),
            "Remove Legendary launch wrappers before using MyGS runtime settings"
        );
        ensure!(
            output
                .get("pre_launch_command")
                .and_then(Value::as_str)
                .is_none_or(|s| s.is_empty()),
            "Legendary pre-launch commands are unsupported; configure the game runtime in MyGS"
        );
        let mut game_args = Vec::new();
        for key in ["game_parameters", "user_parameters", "egl_parameters"] {
            game_args.extend(string_array(&output, key)?);
        }
        game_args.extend(settings.extra_args.clone());
        let mut env = BTreeMap::new();
        if let Some(object) = output.get("environment").and_then(Value::as_object) {
            ensure!(object.len() <= 256, "Too many game environment values");
            for (key, value) in object {
                ensure!(
                    !key.is_empty() && !key.contains(['=', '\0']),
                    "Invalid game environment key"
                );
                let value = value
                    .as_str()
                    .filter(|s| !s.contains('\0'))
                    .context("Invalid game environment value")?;
                env.insert(key.clone(), value.into());
            }
        }
        env.remove("LEGENDARY_WRAPPER_EXE");
        // Environment ownership is assigned by MyGS after provider data is parsed.
        env.remove("MYGS_ENVIRONMENT_ID");
        env.remove("MYGS_INSTALLER_SESSION");
        // The owner's own variables for this game (never logged) come after the provider's.
        env.extend(owner_env);
        let steam_root = settings
            .steam_client_path
            .clone()
            .or_else(steam_client_path);
        let umu_id = crate::umu::game_id(&self.0.root, app);
        let (executable, args, requirements, prefix, without_steam_input) = match settings.runner {
            RunnerKind::Native => (game_executable, game_args, Vec::new(), None, false),
            kind => {
                // The store contract code environment-required depends on this text (contract.rs `classify`).
                let runner = selected_runner.context("No compatible runtime found")?;
                let environments = mygs_runners::EnvironmentStore::with_config_root(
                    self.shared_root().to_path_buf(),
                )?;
                let environment = if let Some(id) = shared_game.environment_id.as_deref() {
                    env.insert("MYGS_ENVIRONMENT_ID".into(), id.into());
                    // A changed tool is prepared first, as Steam and local games do. The copy
                    // is blocking work.
                    let (store, environment, tool, config, stopped) = (
                        environments.clone(),
                        id.to_owned(),
                        runner.clone(),
                        shared.clone(),
                        stopped,
                    );
                    tokio::task::spawn_blocking(move || {
                        store.prepare_for_launch(&environment, &tool, &config, &stopped)
                    })
                    .await??;
                    environments.load(id)?
                } else {
                    let prefix = settings
                        .prefix
                        .unwrap_or_else(|| self.0.root.join("prefixes").join(app));
                    absolute(&prefix, "Runtime prefix")?;
                    // Preserve the existing Epic prefix and lazy initialization. Explicit environment
                    // adoption is a management action, never a side effect of preparing a launch.
                    private_dir(&prefix)?;
                    mygs_runners::EnvironmentProfile {
                        id: format!("epic-{}", &epic_game_id(app)[..32]),
                        name: None,
                        prefix,
                        architecture: mygs_runners::WindowsArch::Win64,
                        components: shared_game
                            .components
                            .unwrap_or_else(|| shared.components.clone()),
                        state: mygs_runners::EnvironmentState::Ready,
                    }
                };
                let umu = if kind == RunnerKind::Proton {
                    let config = mygs_runners::CompatibilityConfig {
                        umu_executable: shared.umu_executable.clone(),
                        ..shared.clone()
                    };
                    match mygs_runners::resolve_umu(&config) {
                        Ok(path) => Some(path),
                        Err(error) if config.umu_executable.is_some() => return Err(error),
                        Err(_) => None,
                    }
                } else {
                    None
                };
                let steam = if kind == RunnerKind::Proton && umu.is_none() {
                    Some(
                        settings
                            .steam_client_path
                            .or_else(steam_client_path)
                            .filter(|path| path.is_dir())
                            .context(
                                // The store contract code environment-required depends on this text (contract.rs `classify`).
                                "Proton needs umu-run or an existing Steam client directory",
                            )?,
                    )
                } else {
                    None
                };
                let proton = umu
                    .as_deref()
                    .map(|executable| mygs_runners::ProtonContext::Umu {
                        executable,
                        game_id: umu_id.as_deref().unwrap_or("umu-default"),
                        store: Some("egs"),
                    })
                    .or_else(|| {
                        steam
                            .as_deref()
                            .map(|client_root| mygs_runners::ProtonContext::Steam {
                                client_root,
                                library_roots: &[],
                                app_id: "0",
                            })
                    });
                if kind == RunnerKind::Proton {
                    self.add_anti_cheat_runtimes(&dir, steam_root.as_deref(), &mut env)?;
                }
                // Prerequisites run once per prefix, with the game's own runner and environment.
                let mut requirements = Vec::new();
                let pending = crate::prerequisites::listed(&self.0.root, app, &dir)
                    .unwrap_or_else(|error| {
                        mygs_library::log::line(
                            "epic",
                            &format!("ignoring the requirements of {app}: {error:#}"),
                        );
                        None
                    })
                    .filter(|p| !crate::prerequisites::is_recorded(&environment.prefix, &p.keys));
                if let Some(p) = pending {
                    let installer =
                        mygs_runners::resolve_windows_launch(mygs_runners::WindowsLaunchRequest {
                            libexec: mygs_library::programs::libexec(),
                            overlays_root: environments.runtime_overlays(),
                            executable: &p.path,
                            args: &p.args,
                            cwd: p.path.parent().unwrap_or(&dir),
                            runner: &runner,
                            environment: &environment,
                            proton,
                            env: env.clone(),
                            esync: true,
                            fsync: true,
                        })?;
                    requirements.push(Requirement {
                        name: p.name,
                        keys: p.keys,
                        prefix: environment.prefix.clone(),
                        executable: installer.executable,
                        args: installer.args,
                        cwd: installer.cwd,
                        env: installer.env,
                    });
                }
                let recipe =
                    mygs_runners::resolve_windows_launch(mygs_runners::WindowsLaunchRequest {
                        libexec: mygs_library::programs::libexec(),
                        overlays_root: environments.runtime_overlays(),
                        executable: &game_executable,
                        args: &game_args,
                        cwd: &cwd,
                        runner: &runner,
                        environment: &environment,
                        proton,
                        env,
                        // Always on; an older per-game "off" no longer applies.
                        esync: true,
                        fsync: true,
                    })?;
                env = recipe.env;
                (
                    recipe.executable,
                    recipe.args,
                    requirements,
                    Some(environment.prefix.clone()),
                    recipe.proton_without_steam_input,
                )
            }
        };
        mygs_library::log::stage("prepare.environment", "store=epic");
        validate_installation(&self.0.root, app, &dir)?;
        Ok(LaunchRecipe {
            install_path: dir,
            executable,
            args,
            cwd,
            env,
            requirements,
            offline,
            prefix,
            proton_without_steam_input: without_steam_input,
        })
    }

    /// Point Proton at Steam's anti-cheat runtime for each anti-cheat the game folder
    /// carries. Without the runtime the game cannot start, so the launch says so.
    pub(super) fn add_anti_cheat_runtimes(
        &self,
        directory: &Path,
        steam_root: Option<&Path>,
        env: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        for kind in mygs_runners::AntiCheat::in_game_folder(directory) {
            let Some(runtime) = steam_root.and_then(|root| mygs_runners::find_runtime(kind, root))
            else {
                return Err(
                    anyhow::Error::new(EpicLaunchError::RuntimeRequired).context(format!(
                        "{} (Steam app {}) is not installed",
                        kind.runtime_name(),
                        kind.app_id()
                    )),
                );
            };
            env.insert(kind.env_name().into(), runtime.to_string_lossy().into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_is_given_up_when_it_is_dropped() {
        let launch = Arc::new(());
        let stopped = given_up(&launch);
        let next_step = stopped.clone();
        assert!(!stopped() && !next_step());
        drop(launch);
        assert!(stopped() && next_step());
    }
}
