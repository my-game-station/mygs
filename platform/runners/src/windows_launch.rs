//! Windows command construction. Recipes may contain credentials: never log or serialize them.
use super::*;

#[derive(Clone, Copy)]
pub enum ProtonContext<'a> {
    Steam {
        client_root: &'a Path,
        library_roots: &'a [PathBuf],
        app_id: &'a str,
    },
    Umu {
        executable: &'a Path,
        game_id: &'a str,
        store: Option<&'a str>,
    },
}
pub struct WindowsLaunchRequest<'a> {
    pub libexec: Option<PathBuf>,
    pub executable: &'a Path,
    pub args: &'a [String],
    pub cwd: &'a Path,
    pub overlays_root: PathBuf,
    pub runner: &'a Runner,
    pub environment: &'a EnvironmentProfile,
    pub proton: Option<ProtonContext<'a>>,
    pub env: BTreeMap<String, String>,
    pub esync: bool,
    pub fsync: bool,
}
#[derive(Clone)]
pub struct LaunchRecipe {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    /// Proton started by MyGS itself (umu, or Proton with the Steam client's directory), not by
    /// the Steam client app, so the game has no Steam Input. Set here only, never from the
    /// environment.
    pub proton_without_steam_input: bool,
}

fn runnable(path: &Path) -> Result<()> {
    safe_absolute(path)?;
    ensure!(
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0),
        "Selected runtime is not executable"
    );
    Ok(())
}

/// Resolve only installed UMU. Resolution never downloads or replaces a runner.
pub fn resolve_umu(config: &CompatibilityConfig) -> Result<PathBuf> {
    if let Some(path) = &config.umu_executable {
        runnable(path)?;
        return Ok(path.clone());
    }
    if let Some(item) = RuntimeManager::from_home()?
        .installed()?
        .into_iter()
        .filter(|r| r.kind == "umu")
        // Numeric order: 1.10.0 is newer than 1.9.0.
        .max_by_key(|r| crate::compatibility::version_key(&r.version))
    {
        runnable(&item.executable)?;
        return Ok(item.executable);
    }
    for directory in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
    {
        let path = directory.join("umu-run");
        if runnable(&path).is_ok() {
            return Ok(path);
        }
    }
    bail!("Proton requires an installed UMU launcher")
}

/// NVIDIA hosts get DXVK-NVAPI; a provider's own value wins.
fn enable_nvapi(env: &mut BTreeMap<String, String>, nvidia: bool) {
    if nvidia {
        env.entry("PROTON_ENABLE_NVAPI".into())
            .or_insert_with(|| "1".into());
    }
}

pub const STEAM_COMPAT_LIBRARY_PATHS: &str = "STEAM_COMPAT_LIBRARY_PATHS";

/// Proton expects steamapps directories and writes their parents to libraryfolders.vdf.
pub fn proton_steam_library_paths(roots: &[PathBuf]) -> Result<String> {
    let mut paths = Vec::new();
    for root in roots {
        safe_absolute(root)?;
        let apps = root.join("steamapps");
        let path = apps.to_str().context("Invalid Steam library path")?;
        ensure!(
            !path.contains(':') && apps.is_dir(),
            "Invalid Steam library path"
        );
        if !paths.iter().any(|existing| existing == &apps) {
            paths.push(apps);
        }
    }
    std::env::join_paths(paths)?
        .into_string()
        .map_err(|_| anyhow::anyhow!("Invalid Steam library path"))
}

/// A store link a launch opens instead of a program (`steam2ea://launchgame/<app>?...`):
/// a scheme of two or more characters (one would be a drive letter) and `://`, never `file:`
/// (a path) or `steam:` (a Steam client handoff), and no whitespace or control characters.
pub fn is_launch_link(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once("://") else {
        return false;
    };
    text.len() <= 2048
        && scheme.len() >= 2
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
        && !scheme.eq_ignore_ascii_case("file")
        && !scheme.eq_ignore_ascii_case("steam")
        && !rest.is_empty()
        && !text.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub fn resolve_windows_launch(request: WindowsLaunchRequest<'_>) -> Result<LaunchRecipe> {
    let WindowsLaunchRequest {
        libexec: _,
        executable,
        args,
        cwd,
        runner,
        overlays_root,
        environment,
        proton,
        mut env,
        esync,
        fsync,
    } = request;
    // A store link (`steam2ea://`) is handed to Proton's steam.exe unchanged, as Steam does:
    // steam.exe opens a target that is not an `.exe` with ShellExecute, and applies its EA app
    // workarounds to `link2ea://` and `steam2ea://`.
    let link = runner.kind == RunnerKind::Proton
        && matches!(proton, Some(ProtonContext::Steam { .. }))
        && executable.to_str().is_some_and(is_launch_link);
    if !link {
        safe_absolute(executable)?;
    }
    safe_absolute(cwd)?;
    ensure!(
        (link || executable.is_file()) && cwd.is_dir(),
        "Game executable or working directory is missing"
    );
    ensure!(
        args.len() <= 256 && args.iter().all(|a| a.len() <= 8192 && !a.contains('\0')),
        "Invalid launch arguments"
    );
    ensure!(
        env.len() <= 256
            && env.iter().all(|(k, v)| !k.is_empty()
                && k.len() <= 256
                && !k.contains(['=', '\0'])
                && v.len() <= 65536
                && !v.contains('\0')),
        "Invalid launch environment"
    );
    if runner.kind == RunnerKind::Native {
        runnable(executable)?;
        return Ok(LaunchRecipe {
            executable: executable.into(),
            args: args.into(),
            cwd: cwd.into(),
            env,
            proton_without_steam_input: false,
        });
    }
    environment.ensure_ready()?;
    runnable(&runner.path)?;
    // The host validates this against the installed catalogue when acquiring a
    // registered environment. Legacy ephemeral profiles have no environment ID.
    env.insert(
        "MYGS_RUNNER_BINDING".into(),
        serde_json::to_string(&RunnerBinding::from_runner(runner)?)?,
    );
    let component_dlls = crate::components::component_overrides(environment, runner.kind)?;
    // Provider authentication values survive; runtime location is always determined here.
    for key in [
        "WINEPREFIX",
        "WINEARCH",
        "STEAM_COMPAT_DATA_PATH",
        "STEAM_COMPAT_CLIENT_INSTALL_PATH",
        STEAM_COMPAT_LIBRARY_PATHS,
        "PROTONPATH",
        "GAMEID",
        "STORE",
        "SteamAppId",
        "SteamGameId",
        "PROTON_NO_ESYNC",
        "PROTON_NO_FSYNC",
    ] {
        env.remove(key);
    }
    env.insert("WINEESYNC".into(), if esync { "1" } else { "0" }.into());
    env.insert("WINEFSYNC".into(), if fsync { "1" } else { "0" }.into());
    let mut command = runner.path.clone();
    let mut arguments = vec![];
    if runner.kind == RunnerKind::Proton {
        ensure!(
            environment.architecture == WindowsArch::Win64,
            "Proton requires a win64 environment"
        );
        env.insert(
            "PROTON_NO_ESYNC".into(),
            if esync { "" } else { "1" }.into(),
        );
        env.insert(
            "PROTON_NO_FSYNC".into(),
            if fsync { "" } else { "1" }.into(),
        );
        enable_nvapi(&mut env, Path::new("/proc/driver/nvidia/version").exists());
        let context = proton.context("Proton launch context is required")?;
        // Keep the binding and support lookup on the installed package for leases and sweep.
        let runtime = runner.path.parent().context("Proton path has no parent")?;
        // MyNav decides at spawn. Keep Proton's Wayland fallback ready even
        // when both binaries are present now. The installed runtime stays intact.
        let overlay =
            crate::runtime_overlay::prepare(runtime, &overlays_root).unwrap_or_else(|error| {
                mygs_library::log::line(
                    "launch",
                    &format!(
                        "Proton runtime overlay unavailable, using the plain runtime: {error:#}"
                    ),
                );
                None
            });
        match context {
            ProtonContext::Steam {
                client_root,
                library_roots,
                app_id,
            } => {
                safe_absolute(client_root)?;
                ensure!(
                    client_root.is_dir()
                        && !app_id.is_empty()
                        && app_id.len() <= 20
                        && app_id.bytes().all(|b| b.is_ascii_digit()),
                    "Invalid Steam launch context"
                );
                env.insert(
                    "STEAM_COMPAT_DATA_PATH".into(),
                    environment.prefix.to_string_lossy().into(),
                );
                env.insert(
                    "STEAM_COMPAT_CLIENT_INSTALL_PATH".into(),
                    client_root.to_string_lossy().into(),
                );
                if !library_roots.is_empty() {
                    env.insert(
                        STEAM_COMPAT_LIBRARY_PATHS.into(),
                        proton_steam_library_paths(library_roots)?,
                    );
                }
                env.insert("SteamAppId".into(), app_id.into());
                env.insert("SteamGameId".into(), app_id.into());
                if let Some(dir) = overlay {
                    command = dir.join("proton");
                }
                arguments.push("waitforexitandrun".into());
            }
            ProtonContext::Umu {
                executable,
                game_id,
                store,
            } => {
                runnable(executable)?;
                crate::support_runtime::prepare_umu_support(runner, &mut env)?;
                ensure!(
                    safe_id(game_id) && store.is_none_or(safe_id),
                    "Invalid UMU launch context"
                );
                command = executable.into();
                env.insert(
                    "PROTONPATH".into(),
                    overlay
                        .as_deref()
                        .unwrap_or(runtime)
                        .to_string_lossy()
                        .into(),
                );
                env.insert(
                    "WINEPREFIX".into(),
                    environment.prefix.to_string_lossy().into(),
                );
                env.insert("GAMEID".into(), game_id.into());
                if let Some(store) = store {
                    env.insert("STORE".into(), store.into());
                }
            }
        }
    } else {
        env.insert(
            "WINEPREFIX".into(),
            environment.wine_prefix()?.to_string_lossy().into(),
        );
        env.insert(
            "WINEARCH".into(),
            match environment.architecture {
                WindowsArch::Win32 => "win32",
                WindowsArch::Win64 => "win64",
            }
            .into(),
        );
    }
    if !component_dlls.is_empty() {
        let overrides = env.entry("WINEDLLOVERRIDES".into()).or_default();
        if !overrides.is_empty() {
            overrides.push(';');
        }
        overrides.push_str(&component_dlls.join(","));
        overrides.push_str("=n");
    }
    // Component mutation is a separate leased operation. Explicit disabled choices are safe
    // runtime switches; installed overrides must already have been applied to this prefix.
    if environment.components.dxvk == ComponentChoice::Disabled {
        env.insert("PROTON_USE_WINED3D".into(), "1".into());
        if runner.kind == RunnerKind::Wine {
            let overrides = env.entry("WINEDLLOVERRIDES".into()).or_default();
            if !overrides.is_empty() {
                overrides.push(';');
            }
            overrides.push_str("d3d8,d3d9,d3d10core,d3d11,dxgi=b");
        }
    }
    if environment.components.vkd3d == ComponentChoice::Disabled {
        let overrides = env.entry("WINEDLLOVERRIDES".into()).or_default();
        if !overrides.is_empty() {
            overrides.push(';');
        }
        overrides.push_str("d3d12,d3d12core=");
    }
    arguments.push(executable.to_string_lossy().into());
    arguments.extend_from_slice(args);
    Ok(LaunchRecipe {
        executable: command,
        args: arguments,
        cwd: cwd.into(),
        env,
        // Every Proton context here is a launch MyGS runs itself.
        proton_without_steam_input: runner.kind == RunnerKind::Proton,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn steam_library_paths_are_validated_and_deduplicated_in_input_order() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("Game Library");
        let shared = root.path().join("Shared Library");
        for library in [&game, &shared] {
            std::fs::create_dir_all(library.join("steamapps")).unwrap();
        }
        assert_eq!(
            proton_steam_library_paths(&[game.clone(), shared.clone(), game.clone()]).unwrap(),
            format!(
                "{}/steamapps:{}/steamapps",
                game.display(),
                shared.display()
            )
        );
        let separator = root.path().join("invalid:library");
        std::fs::create_dir_all(separator.join("steamapps")).unwrap();
        for invalid in ["relative".into(), root.path().join("missing"), separator] {
            assert!(proton_steam_library_paths(&[invalid]).is_err());
        }
    }

    #[test]
    fn launch_links_need_a_real_scheme_and_no_whitespace() {
        for good in [
            "steam2ea://launchgame/1225570?platform=steam&theme=un2",
            "LINK2EA://launchgame/1",
            "uplay://launch/635/0",
        ] {
            assert!(is_launch_link(good), "{good}");
        }
        for bad in [
            "file:///etc/passwd",
            "steam://run/1",
            "c://x",
            "://x",
            "steam2ea://",
            "steam2ea://launch game/1",
            "steam2ea://x\u{7}",
            "1ea://x",
            "Game.exe",
            "/games/Game.exe",
        ] {
            assert!(!is_launch_link(bad), "{bad}");
        }
    }

    #[test]
    fn nvapi_is_enabled_only_on_nvidia_hosts_and_never_overrides_a_provider_value() {
        let mut env = BTreeMap::new();
        enable_nvapi(&mut env, false);
        assert!(env.is_empty());
        enable_nvapi(&mut env, true);
        assert_eq!(env["PROTON_ENABLE_NVAPI"], "1");
        env.insert("PROTON_ENABLE_NVAPI".into(), "0".into());
        enable_nvapi(&mut env, true);
        assert_eq!(env["PROTON_ENABLE_NVAPI"], "0");
    }
}
