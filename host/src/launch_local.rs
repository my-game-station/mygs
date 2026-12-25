//! Local play on the host's own display: the library, the display profile and the local launch.
use super::*;

pub async fn library(socket: &Path, client: &TrustedClient) -> Result<Vec<crate::GameInfo>> {
    let request = FeatureRequest {
        request_id: 0,
        method: "GET".into(),
        path: "/mygs/v1/library".into(),
        body: None,
        if_none_match: None,
    };
    let response = feature::forward(socket, client, &request).await?;
    ensure!(response.header.status == 200, "owner library unavailable");
    let value: Value = serde_json::from_slice(&response.body)?;
    let games = value["games"]
        .as_array()
        .context("owner library missing games")?;
    games
        .iter()
        .map(|game| {
            let id = game["id"].as_str().context("owner game ID missing")?;
            let name = game["name"].as_str().context("owner game name missing")?;
            ensure!(
                valid_game_id(id) && !name.is_empty(),
                "invalid owner game metadata"
            );
            Ok(crate::GameInfo {
                id: id.into(),
                name: name.into(),
            })
        })
        .collect()
}

pub(super) fn local_display_config(profile: &Path) -> Result<crate::HostConfig> {
    local_display_config_in(profile, crate::bootstrap::bundled_compositor())
}

/// `local_display_config` with the bundled Streamscope passed in.
fn local_display_config_in(
    profile: &Path,
    bundled: Option<std::path::PathBuf>,
) -> Result<crate::HostConfig> {
    // Owner-local guard files live in <owner>/local; streaming configuration
    // lives in <owner>/native. Direct host profiles may carry host.json beside them.
    let direct = profile.join("host.json");
    let configured = if direct.try_exists()? {
        direct
    } else {
        profile
            .parent()
            .context("local owner profile has no parent")?
            .join("native/host.json")
    };
    if configured.try_exists()? {
        let mut config = crate::HostConfig::load(&configured)
            .context("cannot load the local display compositor configuration")?;
        // As for a stream: plain `gamescope` means the bundle.
        config.compositor_binary =
            crate::bootstrap::managed_compositor(&config.compositor_binary, bundled);
        Ok(config)
    } else {
        // Local play is available before Hosting has initialized native/host.json.
        let mut config = crate::HostConfig::default();
        if let Some(binary) = bundled {
            config.compositor_binary = binary;
        }
        Ok(config)
    }
}

/// How a local game is shown: inside Streamscope nested in the desktop through its Wayland
/// backend on every machine, also one whose screens are on another GPU than the game's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalPlayPath {
    Wayland,
    /// Its own window without Streamscope: only through the test override.
    OwnWindow,
}

impl LocalPlayPath {
    /// Wayland, unless the test-only `MYGS_LOCAL_PLAY` (`wayland` or `own-window`) forces a path.
    pub fn from_env() -> Result<Self> {
        let value = std::env::var_os("MYGS_LOCAL_PLAY");
        let value = value
            .as_deref()
            .map(|v| v.to_str().context("MYGS_LOCAL_PLAY is not text"))
            .transpose()?;
        let play = Self::parse(value)?;
        if value.is_some_and(|v| !v.is_empty()) {
            mygs_library::log::line("local-play", &format!("MYGS_LOCAL_PLAY forces {play:?}"));
        }
        Ok(play)
    }

    fn parse(value: Option<&str>) -> Result<Self> {
        match value.unwrap_or_default() {
            "" | "wayland" => Ok(Self::Wayland),
            "own-window" => Ok(Self::OwnWindow),
            other => {
                anyhow::bail!(
                    "MYGS_LOCAL_PLAY={other:?} is not supported; use wayland or own-window"
                )
            }
        }
    }
}

/// The GPU the game renders on, as `--prefer-vk-device`: the host's GPU for games
/// (`hosting.adapter`, kept in host.json), else the highest ranked of several GPUs. `None` on a
/// single-GPU machine leaves Streamscope its default device.
fn local_render_device(
    stored: &crate::HostConfig,
    automatic: impl FnOnce() -> Option<String>,
) -> Option<String> {
    stored
        .render_gpu
        .as_ref()
        .map(|gpu| gpu.vk_device.clone())
        .or_else(automatic)
}

/// The wrapper mode for a targeted local launch, with the resolved output applied. A launch
/// without a target (an installer, for one) keeps its own window, as before standard settings.
fn local_display_target(
    target: Option<crate::StreamTarget>,
    output: &mygs_page::standard::Applied,
) -> Result<Option<crate::StreamTarget>> {
    let Some(mut display) = target else {
        return Ok(None);
    };
    if let Some(resolution) = &output.resolution {
        (display.width, display.height) = crate::applied_dimensions(resolution)?;
    }
    if let Some(fps) = output.fps {
        display.fps = fps;
    }
    Ok(Some(display))
}

/// Add an owned visible compositor (Streamscope) to non-extension local launches. The guard
/// still owns the entire process group, cwd and original Steam/runner environment.
pub(crate) const COMPOSITORS: [&str; 3] = ["gamescope", "gamescope-mygs", "streamscope"];

/// The game command without the local Streamscope window around it. A Steam install step
/// runs alone: in a window of its own each step's compositor ended it (Unravel Two).
pub fn without_local_compositor(game: &mut Game) {
    let wrapped = game
        .executable
        .file_name()
        .and_then(|v| v.to_str())
        .is_some_and(|v| COMPOSITORS.contains(&v));
    if let Some(at) = wrapped
        .then(|| game.args.iter().position(|arg| arg == "--"))
        .flatten()
        .filter(|at| at + 1 < game.args.len())
    {
        game.executable = game.args[at + 1].clone().into();
        game.args.drain(..=at + 1);
    }
}

pub(super) fn local_display_game(
    game: &Game,
    target: crate::StreamTarget,
    binary: &Path,
    gamescope_args: &[String],
    prefer_vk_device: Option<&str>,
) -> Result<Game> {
    target.validate_local()?;
    ensure!(
        !std::iter::once(game.executable.as_os_str())
            .chain(game.args.iter().map(std::ffi::OsStr::new))
            .any(|arg| Path::new(arg)
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|v| COMPOSITORS.contains(&v))),
        "local display target cannot wrap an existing Gamescope launch"
    );
    // Resolve configured names through PATH, matching direct process execution. No shell.
    let executable = if binary.is_absolute() {
        binary.to_path_buf()
    } else {
        ensure!(
            binary.components().count() == 1,
            "local compositor path must be absolute or a command name"
        );
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|directory| directory.join(binary))
            .find(|p| {
                p.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
            .context("configured local display compositor is unavailable")?
    };
    let metadata = executable
        .metadata()
        .context("configured local display compositor is unavailable")?;
    ensure!(
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
        "local display compositor is not executable"
    );
    let mut wrapped = game.clone();
    // Streamscope's MyGS mode: its close button hands the game to MyGS to close.
    wrapped.env.insert("MYGS_STREAMSCOPE".into(), "1".into());
    // Wine's Wayland driver gets Streamscope's own socket.
    let (key, value) = mss_media::STREAMSCOPE_WAYLAND_GAMES;
    wrapped.env.insert(key.into(), value.into());
    // One display mode, the screen's: a resolution the game saved on another device is
    // not offered, and with Wine's fullscreen hack off the picture and the pointer map 1:1. The
    // game's own WINE_DISABLE_FULLSCREEN_HACK or Wine scaling setting still wins.
    if let Some((key, value)) = crate::gamescope_env::wine_fullscreen_for_size_report(&game.env) {
        wrapped.env.insert(key.into(), value.into());
    }
    wrapped.env.insert("MYGS_ONE_MODE".into(), "1".into());
    // Capture starts only when a device takes the game over: no PipeWire node and no
    // capture thread while the game plays here.
    wrapped
        .env
        .insert("MYGS_CAPTURE_ON_DEMAND".into(), "1".into());
    let fullscreen = target.fullscreen.unwrap_or(true);
    if fullscreen {
        // Streamscope follows the game's window: a launcher or splash shows at its own
        // size as a normal window, the game goes full screen when its window covers the screen.
        wrapped
            .env
            .insert("MYGS_STREAMSCOPE_FOLLOW_WINDOW".into(), "1".into());
    }
    wrapped.executable = executable.canonicalize()?;
    wrapped.args = vec![
        "--expose-wayland".into(),
        "-W".into(),
        target.width.to_string(),
        "-H".into(),
        target.height.to_string(),
        "-w".into(),
        target.width.to_string(),
        "-h".into(),
        target.height.to_string(),
        "-r".into(),
        target.fps.to_string(),
    ];
    if fullscreen {
        wrapped.args.push("-f".into());
    }
    // Gamescope exposes a millisecond delay rather than a visibility switch.
    // Its signed option parser accepts at most i32::MAX (about 24 days).
    wrapped.args.extend([
        "--hide-cursor-delay".into(),
        if target.hide_cursor.unwrap_or(true) {
            "0"
        } else {
            "2147483647"
        }
        .into(),
    ]);
    wrapped.args.extend([
        "--scaler".into(),
        match target.aspect.unwrap_or_default() {
            crate::AspectMode::Fit => "fit",
            crate::AspectMode::Fill => "fill",
            crate::AspectMode::Stretch => "stretch",
        }
        .into(),
    ]);
    // Render on the host's GPU for games, as the stream path does: on a hybrid PC Streamscope
    // would otherwise render on its first Vulkan device, often the integrated GPU.
    if let Some(device) = prefer_vk_device {
        wrapped
            .args
            .extend(["--prefer-vk-device".into(), device.into()]);
    }
    wrapped.args.extend_from_slice(gamescope_args);
    wrapped.args.extend([
        "--".into(),
        game.executable
            .to_str()
            .context("invalid local game path")?
            .into(),
    ]);
    wrapped.args.extend(game.args.iter().cloned());
    Ok(wrapped)
}

/// A store-link launch in the Streamscope window: Proton's `steam.exe` exits once it
/// opened the link, and Streamscope's reaper would then stop the EA app and the game. The
/// window's primary child becomes `myhost launch-hold`, which waits for every descendant.
/// The launch guard stays outside the compositor: it holds the Steam core, Cloud session and
/// Steam client in this process, which the compositor's child cannot share.
pub(super) fn hold_link_launch(game: &mut Game, mygs_host: &Path) -> Result<()> {
    let at = game
        .args
        .iter()
        .position(|arg| arg == "--")
        .context("local compositor command has no game")?;
    let host = mygs_host.to_str().context("invalid myhost path")?;
    game.args.splice(
        at + 1..at + 1,
        [host.into(), "launch-hold".into(), "--".into()],
    );
    Ok(())
}

/// Owner-local entry point. No media/session host is initialized on this path.
/// `play` is the local play path (`LocalPlayPath::from_env`), passed in so a test does not
/// depend on this process's environment.
#[allow(clippy::too_many_arguments)]
pub async fn launch_local_attempt(
    profile: &Path,
    socket: &Path,
    lock: &Path,
    client_id: &str,
    game_id: &str,
    owner_pid: u32,
    target: Option<crate::StreamTarget>,
    launch_action: Option<&str>,
    runtime_runner_id: Option<&str>,
    play: LocalPlayPath,
) -> Result<()> {
    let resolver: &dyn crate::resolver::LaunchResolver = &crate::resolver::DaemonResolver(socket);
    let client = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: client_id.into(),
        name: "This PC".into(),
    };
    client.validate()?;
    ensure!(valid_game_id(game_id), "invalid game identifier");
    let request = crate::resolver::LaunchRequest {
        client: &client,
        game_id,
        target,
        local: true,
        capture: crate::CaptureMethod::Streamscope,
        launch_action,
        runtime_runner_id,
    };
    mygs_library::log::launch_stage("checking");
    let mut launch = resolver
        .resolve(request)
        .await
        .map_err(local_launch_requirement)?;
    mygs_library::log::launch_stages(&crate::launch_progress::stages(
        crate::launch_progress::Plan::of(&launch, mygs_store_steam::client::running),
    ));
    if launch.session.applied.get("epic_offline") == Some(&json!(true)) {
        mygs_library::log::launch_offline();
    }
    let timeline = crate::launch_log::take_timeline(&mut launch);
    // Removes the game's desktop entry and icon when the launch ends, whichever window it got.
    let mut identity = crate::game_identity::take(&mut launch.session.applied);
    let mut launch_attempt = crate::launch_log::Attempt::new(timeline.clone());
    let result = timeline.scope(async {
    let attempt = runtime_retry::Attempt::capture(&launch.game);
    validate_game(&launch.game, game_id)?;
    let mut steam_client = mygs_store_steam::client::PreparedClient::default();
    let mut in_window = false;
    if launch.session.kind != crate::resolver::SessionKind::Extension
        && play == LocalPlayPath::Wayland
        && let Some(display) = local_display_target(target, &launch.session.standard_output)?
    {
        let stored = local_display_config(profile)?;
        crate::streamscope::check_libraries(&stored.compositor_binary).await?;
        let render = local_render_device(&stored, || {
            use crate::host_daemon::devices;
            devices::choose(&devices::gpus(&devices::Roots::system()), "")
                .and_then(devices::Gpu::vk_device)
        });
        if mss_media::screens_on_other_gpu(render.as_deref()) {
            let render = render.as_deref().unwrap_or_default();
            mygs_library::log::line(
                "local-play",
                &format!("screens on another GPU than the game's ({render}); Streamscope presents across GPUs"),
            );
        }
        launch.game = local_display_game(
            &launch.game, display, &stored.compositor_binary, &launch.session.gamescope_args,
            render.as_deref(),
        )?;
        // Only the Streamscope window: a game in its own window already shows its own identity.
        if let Some(identity) = &mut identity {
            identity.dress(&mut launch.game, game_id);
        }
        in_window = true;
    }
    let game = &launch.game;
    validate_game(game, game_id)?;
    let integration = crate::IntegrationConfig {
        api_socket: socket.into(),
        local_game_lock: lock.into(),
        management_socket: socket.into(),
    };
    let mut context = RuntimeContext::new(&integration, client, game)?;
    context.owner_pid = owner_pid;
    context.owner_start = process_start(owner_pid)?;
    context.prepare().await.map_err(local_launch_requirement)?;
    let result = async {
        crate::resolver::check_progress(&launch)?;
        let _epic_installation=crate::resolver::prepare_epic_installation(&launch)?;
        let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        let (mut cloud, epic_cloud) = {
            tokio::select! {
                _ = terminate.recv() => anyhow::bail!("Game preparation cancelled"),
                _ = interrupt.recv() => anyhow::bail!("Game preparation cancelled"),
                prepared = async {
                    // Launch runs through the host's own Steam/Epic code.
                    if launch.session.kind.is_store(crate::resolver::STEAM_STORE) {
                        context.prepare_operation(crate::resolver::prepare_steam_launch_with_budget(
                            &mut launch, &mut steam_client, crate::resolver::PreparationBudget::Managed, Some(&context))).await.map(|cloud| (cloud, None))
                    } else if crate::resolver::epic_requirements_pending(&launch) || crate::epic_cloud::pending(&launch) {
                        context.prepare_operation(async {
                            crate::resolver::prepare_epic_requirements(&launch).await?;
                            crate::epic_cloud::prepare(&launch).await
                        }).await.map(|cloud| (None, cloud))
                    } else {
                        // An offline Epic launch only notes that this host's saves are newer.
                        crate::epic_cloud::prepare(&launch).await.map(|cloud| (None, cloud))
                    }
                } => prepared?,
            }
        };
        ensure!(
            !launch.session.live || launch.session.local_session_socket.is_some(),
            "local live session socket is missing"
        );
        // After preparation: install scripts run their steps without the hold.
        if in_window && crate::game_program::link_launch(&launch.game) {
            hold_link_launch(&mut launch.game, &std::env::current_exe()?)?;
        }
        // The daemon's local controllers write it under the same session id (`LocalPads`).
        if let Some((name, seats)) = crate::steam_input_seats::launch_env(&context.session_id) {
            launch.game.env.insert(name, seats);
        }
        // Local takeover: a Steam game MyGS runs itself, not off-listed, plays the
        // host's pads through MyInput under a device view; every other game stays native.
        let steam_app = launch.session.kind.is_store(crate::resolver::STEAM_STORE)
            .then(|| launch.game.env.get("SteamAppId")).flatten();
        let attached = steam_client.runtime.as_ref().is_none_or(|runtime| runtime.is_attached());
        let takeover = steam_app
            .is_some_and(|app| crate::runtime::takeover_for(crate::resolver::STEAM_STORE, app, attached, &crate::runtime::OffList::shipped()))
            .then_some(if in_window { ViewAt::AfterCompositor } else { ViewAt::Game });
        let request = GuardRequestFile::create_resolved(profile, &context, &launch, GuardOptions { local: true, takeover, ..Default::default() })?;
        let played = execute_guard_with_signals(request.path(), steam_client.runtime.as_mut(), cloud.as_mut(), Some((terminate, interrupt)), steam_client.monitor.as_ref().map(|monitor|monitor.watch()), steam_client.started_client.as_ref().map(|client|client.pid())).await;
        if let Some(epic_cloud) = epic_cloud {
            crate::epic_cloud::finish(epic_cloud).await;
        }
        played
    }.await;
    if let Err(cleanup) = steam_client.stop().await {
        return Err(result
            .err()
            .unwrap_or_else(|| anyhow::anyhow!("Steam cleanup failed"))
            .context(format!("Game cleanup remains quarantined: {cleanup}")));
    }
    if result.is_err()
        && let Err(cleanup) = context.clear().await
    {
        return Err(result
            .err()
            .unwrap()
            .context(format!("Game cleanup remains quarantined: {cleanup}")));
    }
    result.map_err(|error| match attempt {
        Some(attempt) => attempt.annotate(error),
        None => error,
    }).map_err(local_launch_requirement)
    }).await;
    match &result {
        Ok(()) => launch_attempt.handoff(), // The local guard records spawned/end at process admission.
        Err(error) => launch_attempt.finish(&crate::launch_log::failure_details(error)),
    }
    result
}

pub(super) fn local_launch_requirement(error: anyhow::Error) -> anyhow::Error {
    if let Some(requirement) = error
        .downcast_ref::<mygs_store_steam::policy::LaunchRequirement>()
        .copied()
    {
        // LocalPlay carries stderr to the UI. Resolution and later Steam setup
        // retain recovery codes with only their canonical, public guidance.
        anyhow::Error::new(requirement).context(requirement.code())
    } else if let Some(cause) = error
        .downcast_ref::<mygs_store_epic::EpicLaunchError>()
        .copied()
    {
        // The Epic update choice and "needs a connection" are found by their code.
        anyhow::Error::new(cause).context(cause.code())
    } else if let Some(typed) = error
        .downcast_ref::<mygs_store_contract::StoreError>()
        .filter(|typed| typed.code == mygs_store_contract::codes::INSTALL_SCRIPT_FAILED)
        .cloned()
    {
        // Its own sentence names the failed step.
        anyhow::Error::new(typed).context(mygs_store_contract::codes::INSTALL_SCRIPT_FAILED)
    } else if let Some(refusal) = error
        .downcast_ref::<mygs_store_contract::StoreError>()
        .and_then(|typed| super::launch_refusal(&typed.code))
    {
        let code = refusal.code.clone();
        anyhow::Error::new(refusal).context(code)
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_failed_install_step_reaches_the_owner_with_its_code_and_step() {
        use mygs_store_contract::{ErrorCategory, StoreError, codes};
        let error = super::local_launch_requirement(anyhow::Error::new(StoreError::new(
            ErrorCategory::Conflict,
            codes::INSTALL_SCRIPT_FAILED,
            "The game's install step \"DirectX\" did not finish. Try again.",
        )));
        let (typed, _) =
            crate::host_daemon::errors::launch_failure(&format!("Error: {error:#}")).unwrap();
        assert_eq!(typed.code, codes::INSTALL_SCRIPT_FAILED);
        assert!(typed.message.contains("\"DirectX\""), "{}", typed.message);
    }

    #[test]
    fn local_display_wraps_only_a_targeted_launch() {
        let output = mygs_page::standard::Applied {
            resolution: Some("1280x720".into()),
            fps: Some(90),
            ..Default::default()
        };
        // An installer or other untargeted local start keeps its own window.
        assert!(
            super::local_display_target(None, &output)
                .unwrap()
                .is_none()
        );
        let target: crate::StreamTarget =
            serde_json::from_value(serde_json::json!({"width":1920,"height":1080,"fps":60}))
                .unwrap();
        let display = super::local_display_target(Some(target), &output)
            .unwrap()
            .unwrap();
        assert_eq!(
            (display.width, display.height, display.fps),
            (1280, 720, 90)
        );
        let kept = super::local_display_target(Some(target), &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!((kept.width, kept.height, kept.fps), (1920, 1080, 60));
    }

    #[test]
    fn local_display_without_hosting_uses_bootstrap_defaults() {
        let root = tempfile::tempdir().unwrap();
        let config = super::local_display_config(&root.path().join("local")).unwrap();
        assert_eq!(
            config.compositor_binary,
            crate::bootstrap::bundled_compositor()
                .unwrap_or_else(|| crate::HostConfig::default().compositor_binary)
        );
        assert!(!root.path().join("native/host.json").exists());
    }

    #[test]
    fn local_display_reads_the_owner_native_profile() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("local")).unwrap();
        std::fs::create_dir(root.path().join("native")).unwrap();
        let config = crate::HostConfig {
            compositor_binary: "/fixture/gamescope-mygs".into(),
            ..Default::default()
        };
        let file = root.path().join("native/host.json");
        std::fs::write(&file, serde_json::to_vec(&config).unwrap()).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            super::local_display_config(&root.path().join("local"))
                .unwrap()
                .compositor_binary,
            config.compositor_binary
        );
    }

    /// In the Streamscope window a store-link launch runs under `myhost launch-hold`,
    /// so the compositor's reaper does not stop the EA app and game when Proton's script exits.
    /// Local play offers one display mode and turns Wine's fullscreen hack off, unless
    /// the game's own environment says otherwise.
    #[test]
    fn local_play_offers_one_mode_and_turns_the_wine_fullscreen_hack_off() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("streamscope");
        std::fs::write(&binary, "").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let target: crate::StreamTarget =
            serde_json::from_value(serde_json::json!({"width":3840,"height":2160,"fps":60}))
                .unwrap();
        let game = |env: &[(&str, &str)]| mss_session::Game {
            process_visibility: mss_session::ProcessVisibility::HostSteam,
            id: "a".repeat(64),
            name: "Game".into(),
            executable: "/steam/Proton/proton".into(),
            args: vec!["waitforexitandrun".into(), "game.exe".into()],
            cwd: Some("/game".into()),
            env: env
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect(),
        };
        let plain = super::local_display_game(&game(&[]), target, &binary, &[], None).unwrap();
        assert_eq!(plain.env["MYGS_ONE_MODE"], "1");
        assert_eq!(plain.env["WINE_DISABLE_FULLSCREEN_HACK"], "1");
        // A target without a Window choice is full screen: Streamscope follows the window.
        assert_eq!(plain.env["MYGS_STREAMSCOPE_FOLLOW_WINDOW"], "1");
        assert!(plain.args.iter().any(|arg| arg == "-f"));
        let own = super::local_display_game(
            &game(&[("WINE_DISABLE_FULLSCREEN_HACK", "0")]),
            target,
            &binary,
            &[],
            None,
        )
        .unwrap();
        assert_eq!(own.env["WINE_DISABLE_FULLSCREEN_HACK"], "0");
        assert_eq!(own.env["MYGS_ONE_MODE"], "1");
        let fsr = super::local_display_game(
            &game(&[("WINE_FULLSCREEN_FSR", "1")]),
            target,
            &binary,
            &[],
            None,
        )
        .unwrap();
        assert!(!fsr.env.contains_key("WINE_DISABLE_FULLSCREEN_HACK"));
        // Wine may use its Wayland driver on Streamscope's socket; the game's own choice wins.
        assert_eq!(plain.env["MYGS_STREAMSCOPE_WAYLAND_GAMES"], "1");
        assert!(!plain.env.contains_key("PROTON_ENABLE_WAYLAND"));
        let x11 = super::local_display_game(
            &game(&[("PROTON_ENABLE_WAYLAND", "0")]),
            target,
            &binary,
            &[],
            None,
        )
        .unwrap();
        assert_eq!(x11.env["PROTON_ENABLE_WAYLAND"], "0");
        assert_eq!(x11.env["MYGS_STREAMSCOPE_WAYLAND_GAMES"], "1");
    }

    #[test]
    fn install_steps_run_without_the_streamscope_window() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("streamscope");
        std::fs::write(&binary, "").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let game = mss_session::Game {
            process_visibility: mss_session::ProcessVisibility::HostSteam,
            id: "a".repeat(64),
            name: "Unravel Two".into(),
            executable: "/steam/Proton/proton".into(),
            args: vec![
                "waitforexitandrun".into(),
                "steam2ea://launchgame/1225570".into(),
            ],
            cwd: Some("/game".into()),
            env: Default::default(),
        };
        let target: crate::StreamTarget =
            serde_json::from_value(serde_json::json!({"width":1280,"height":720,"fps":60}))
                .unwrap();
        let mut steps = super::local_display_game(&game, target, &binary, &[], None).unwrap();
        assert_ne!(steps.executable, game.executable);
        super::without_local_compositor(&mut steps);
        assert_eq!(steps.executable, game.executable);
        assert_eq!(steps.args, game.args);
        // A game outside the window is left alone.
        let mut plain = game.clone();
        super::without_local_compositor(&mut plain);
        assert_eq!(plain.args, game.args);
    }

    #[test]
    fn a_link_launch_in_the_window_runs_under_the_hold() {
        let link = "steam2ea://launchgame/1225570?platform=steam&theme=un2";
        let game = mss_session::Game {
            process_visibility: mss_session::ProcessVisibility::HostSteam,
            id: "a".repeat(64),
            name: "Unravel Two".into(),
            executable: "/steam/Proton/proton".into(),
            args: vec!["waitforexitandrun".into(), link.into()],
            cwd: Some("/game".into()),
            env: [("SteamAppId".into(), "1225570".into())].into(),
        };
        let target: crate::StreamTarget =
            serde_json::from_value(serde_json::json!({"width":1280,"height":720,"fps":60}))
                .unwrap();
        let mut wrapped =
            super::local_display_game(&game, target, std::path::Path::new("/bin/true"), &[], None)
                .unwrap();
        assert!(crate::game_program::link_launch(&wrapped));
        super::hold_link_launch(&mut wrapped, std::path::Path::new("/opt/mygs/myhost")).unwrap();
        let at = wrapped.args.iter().position(|arg| arg == "--").unwrap();
        assert_eq!(
            wrapped.args[at + 1..],
            [
                "/opt/mygs/myhost",
                "launch-hold",
                "--",
                "/steam/Proton/proton",
                "waitforexitandrun",
                link
            ]
        );
        assert_eq!(wrapped.env["MYGS_STREAMSCOPE"], "1");
    }

    #[test]
    fn local_display_takes_the_bundled_compositor_as_streams_do() {
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("local")).unwrap();
        std::fs::create_dir(root.path().join("native")).unwrap();
        let bundled = std::path::PathBuf::from("/fixture/bundle/gamescope-mygs");
        for (configured, expected) in [
            (Path::new("gamescope"), bundled.as_path()),
            (
                Path::new("/custom/gamescope"),
                Path::new("/custom/gamescope"),
            ),
        ] {
            let config = crate::HostConfig {
                compositor_binary: configured.into(),
                ..Default::default()
            };
            let file = root.path().join("native/host.json");
            std::fs::write(&file, serde_json::to_vec(&config).unwrap()).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
            let loaded =
                super::local_display_config_in(&root.path().join("local"), Some(bundled.clone()))
                    .unwrap();
            assert_eq!(loaded.compositor_binary, expected, "{configured:?}");
        }
        // Without a bundle the configured path stays.
        let loaded = super::local_display_config_in(&root.path().join("local"), None).unwrap();
        assert_eq!(loaded.compositor_binary, Path::new("/custom/gamescope"));
    }

    #[test]
    fn local_play_is_streamscope_unless_the_test_override_says_own_window() {
        use super::LocalPlayPath::{self, *};
        for (value, path) in [
            (None, Wayland),
            (Some(""), Wayland),
            (Some("wayland"), Wayland),
            (Some("own-window"), OwnWindow),
        ] {
            assert_eq!(LocalPlayPath::parse(value).unwrap(), path, "{value:?}");
        }
        for value in ["sdl", "viewer", "OWN-WINDOW", "native"] {
            let error = LocalPlayPath::parse(Some(value)).unwrap_err().to_string();
            assert!(error.contains("wayland or own-window"), "{error}");
        }
    }

    #[test]
    fn local_render_device_is_the_hosts_gpu_for_games_else_the_automatic_choice() {
        let mut stored = crate::HostConfig::default();
        assert_eq!(
            super::local_render_device(&stored, || Some("1002:73bf".into())).as_deref(),
            Some("1002:73bf")
        );
        assert_eq!(super::local_render_device(&stored, || None), None);
        stored.render_gpu = Some(crate::RenderGpu {
            node: "renderD129".into(),
            name: "GPU".into(),
            vk_device: "8086:56a0".into(),
        });
        assert_eq!(
            super::local_render_device(&stored, || panic!("the stored GPU wins")).as_deref(),
            Some("8086:56a0")
        );
    }

    #[test]
    fn local_display_wrap_preserves_owned_runner_environment_and_arguments() {
        let game = mss_session::Game {
            process_visibility: mss_session::ProcessVisibility::HostSteam,
            id: "a".repeat(64),
            name: "Fixture".into(),
            executable: "/game/run".into(),
            args: vec!["argument with spaces".into()],
            cwd: Some("/game".into()),
            env: [
                ("SteamAppId".into(), "123".into()),
                ("STEAM_COMPAT_DATA_PATH".into(), "/prefix".into()),
            ]
            .into(),
        };
        let target = crate::StreamTarget {
            quality: None,
            width: 1280,
            height: 720,
            fps: 120,
            fullscreen: Some(false),
            hide_cursor: Some(false),
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
            aspect: Some(crate::AspectMode::Fit),
        };
        let wrapped = super::local_display_game(
            &game,
            target,
            std::path::Path::new("/bin/true"),
            &["--framerate-limit".into(), "120".into()],
            None,
        )
        .unwrap();
        let mut env = game.env.clone();
        env.insert("MYGS_STREAMSCOPE".into(), "1".into());
        env.insert("MYGS_STREAMSCOPE_WAYLAND_GAMES".into(), "1".into());
        env.insert("WINE_DISABLE_FULLSCREEN_HACK".into(), "1".into());
        env.insert("MYGS_ONE_MODE".into(), "1".into());
        env.insert("MYGS_CAPTURE_ON_DEMAND".into(), "1".into());
        assert_eq!(
            wrapped.env, env,
            "Streamscope runs in its MyGS mode with one display mode"
        );
        assert_eq!(wrapped.cwd, game.cwd);
        assert_eq!(wrapped.process_visibility, game.process_visibility);
        assert_eq!(
            wrapped.args,
            [
                "--expose-wayland",
                "-W",
                "1280",
                "-H",
                "720",
                "-w",
                "1280",
                "-h",
                "720",
                "-r",
                "120",
                "--hide-cursor-delay",
                "2147483647",
                "--scaler",
                "fit",
                "--framerate-limit",
                "120",
                "--",
                "/game/run",
                "argument with spaces"
            ]
        );
        let full = super::local_display_game(
            &game,
            crate::StreamTarget {
                fullscreen: Some(true),
                hide_cursor: Some(true),
                fps: 360,
                ..target
            },
            std::path::Path::new("/bin/true"),
            &[
                "--framerate-limit".into(),
                "360".into(),
                "--adaptive-sync".into(),
            ],
            Some("10de:2204"),
        )
        .unwrap();
        assert!(
            full.args
                .windows(3)
                .any(|args| args == ["--prefer-vk-device", "10de:2204", "--framerate-limit"]),
            "the render GPU is chosen before the game's own gamescope options"
        );
        assert!(!wrapped.args.iter().any(|arg| arg == "--prefer-vk-device"));
        assert!(full.args.windows(2).any(|pair| pair == ["-r", "360"]));
        assert!(
            full.args
                .windows(4)
                .any(|args| args == ["--framerate-limit", "360", "--adaptive-sync", "--"])
        );
        assert!(!wrapped.args.iter().any(|arg| arg == "--adaptive-sync"));
        assert!(full.args.iter().any(|v| v == "-f"));
        assert_eq!(full.env["MYGS_STREAMSCOPE_FOLLOW_WINDOW"], "1");
        assert!(full.args.iter().any(|v| v == "--hide-cursor-delay"));
        assert!(
            super::local_display_game(
                &game,
                target,
                std::path::Path::new("/missing/gamescope"),
                &[],
                None
            )
            .is_err()
        );
        let nested = mss_session::Game {
            executable: "/usr/bin/gamescope".into(),
            ..game
        };
        assert!(
            super::local_display_game(
                &nested,
                target,
                std::path::Path::new("/bin/true"),
                &[],
                None
            )
            .is_err()
        );
    }

    /// A launcher game (Ubisoft Connect first) opens like any other; Streamscope
    /// follows its window, so the launcher shows at its own size.
    #[test]
    fn a_launcher_game_opens_full_screen_and_streamscope_follows_its_window() {
        let game = mss_session::Game {
            process_visibility: Default::default(),
            id: "a".repeat(64),
            name: "Fixture".into(),
            executable: "/usr/bin/umu-run".into(),
            args: vec!["/g/Rayman.exe".into(), "-uplay_steam_mode".into()],
            cwd: None,
            env: Default::default(),
        };
        let target: crate::StreamTarget = serde_json::from_value(
            serde_json::json!({"width":2560,"height":1440,"fps":60,"fullscreen":true}),
        )
        .unwrap();
        let full =
            super::local_display_game(&game, target, std::path::Path::new("/bin/true"), &[], None)
                .unwrap();
        assert_eq!(
            full.args[1..9],
            ["-W", "2560", "-H", "1440", "-w", "2560", "-h", "1440"]
        );
        assert!(full.args.iter().any(|arg| arg == "-f"));
        assert_eq!(full.env["MYGS_STREAMSCOPE_FOLLOW_WINDOW"], "1");
    }

    #[test]
    fn streamscope_is_never_wrapped_again() {
        let game = mss_session::Game {
            process_visibility: Default::default(),
            id: "a".repeat(64),
            name: "Fixture".into(),
            executable: "/opt/mygs/libexec/gamescope-pts/bin/streamscope".into(),
            args: vec![],
            cwd: None,
            env: Default::default(),
        };
        let target: crate::StreamTarget =
            serde_json::from_value(serde_json::json!({"width":1920,"height":1080,"fps":60}))
                .unwrap();
        assert!(
            super::local_display_game(&game, target, std::path::Path::new("/bin/true"), &[], None)
                .is_err()
        );
    }
}
