//! Offline package discovery and explicit, supervised Valve core setup.
use super::RuntimeConfig;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;
#[path = "runtime_setup.rs"]
mod queue;
#[path = "runtime_update.rs"]
pub mod update;

fn override_path(value: Option<OsString>, name: &str) -> Result<Option<PathBuf>> {
    value
        .map(|value| {
            let path = PathBuf::from(value);
            ensure!(
                path.is_absolute() && path.parent().is_some(),
                "{name} must be an absolute path"
            );
            Ok(path)
        })
        .transpose()
}

fn discover_binary(executable: &Path, home: &Path) -> PathBuf {
    let parent = executable.parent().unwrap_or(Path::new("/"));
    #[cfg_attr(not(debug_assertions), allow(unused_mut))]
    let mut candidates = vec![
        parent.join("steam-runtime/mygs-steam-runtime"),
        parent.join("libexec/steam-runtime/mygs-steam-runtime"),
        parent.join("resources/steam-runtime/mygs-steam-runtime"),
        parent.join("../lib/MyGS/steam-runtime/mygs-steam-runtime"),
        parent.join("../lib/mygs/steam-runtime/mygs-steam-runtime"),
        parent.join("../share/MyGS/steam-runtime/mygs-steam-runtime"),
        parent.join("../share/mygs/steam-runtime/mygs-steam-runtime"),
        home.join(".local/opt/mygs/libexec/steam-runtime/mygs-steam-runtime"),
    ];
    // A source checkout can run the same prepared resources as a release bundle. Never in a
    // release, which names no folder of its build machine.
    #[cfg(debug_assertions)]
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../local/desktop-resources/steam-runtime/mygs-steam-runtime"),
    );
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| parent.join("libexec/steam-runtime/mygs-steam-runtime"))
}

pub(super) fn runtime_root(data_home: &Path) -> Result<PathBuf> {
    Ok(override_path(
        std::env::var_os("MYGS_STEAM_RUNTIME_ROOT"),
        "MYGS_STEAM_RUNTIME_ROOT",
    )?
    .unwrap_or_else(|| mygs_library::layout::data(data_home).join("steam/runtime")))
}

pub(super) fn config_from_environment() -> Result<RuntimeConfig> {
    let dirs = mygs_library::home::get();
    let home = dirs.home()?;
    let data = dirs.data()?;
    let managed = mygs_library::layout::data(data).join("steam");
    Ok(RuntimeConfig {
        binary: override_path(
            std::env::var_os("MYGS_STEAM_RUNTIME_BINARY"),
            "MYGS_STEAM_RUNTIME_BINARY",
        )?
        .unwrap_or(discover_binary(&std::env::current_exe()?, home)),
        root: runtime_root(data)?,
        home: override_path(
            std::env::var_os("MYGS_STEAM_RUNTIME_HOME"),
            "MYGS_STEAM_RUNTIME_HOME",
        )?
        .unwrap_or_else(|| managed.join("home")),
    })
}

// Match the native helper's minimum layout before reserving a sign-in attempt.
// Package setup still verifies hashes and the helper still validates its ABI/version.
pub(crate) fn require_payload(config: &RuntimeConfig) -> Result<()> {
    let required = [
        "linux64/steamclient.so",
        "linux32/steamclient.so",
        "ubuntu12_32/steamservice.so",
        "ubuntu12_32/steam-runtime/run.sh",
        "native/steamserviced",
        "native/libmygs-steam-bootstrap64.so",
        "native/libmygs-steam-bootstrap32.so",
        "package/steam_client_ubuntu12.manifest",
    ];
    if required
        .iter()
        .any(|file| !config.root.join(file).is_file())
    {
        return Err(crate::policy::LaunchRequirement::RuntimeSetup.into());
    }
    Ok(())
}

/// The standalone core is installed on this machine (its payload files are in place).
pub fn core_installed() -> bool {
    RuntimeConfig::from_env()
        .and_then(|config| require_payload(&config))
        .is_ok()
}

/// The `SteamClientNNN` interfaces the installed build exports, as setup's probe recorded them in
/// the runtime marker. A marker without them (installed by an older version) reads as none. With no core
/// installed yet, setup at Play installs Valve's latest build, which exports `SteamClient023`, so
/// routing must not send the game to the Steam app; setup's probe then records the real list.
pub fn steam_client_versions(root: &Path) -> Vec<String> {
    let marker = root.join(".mygs-steam-runtime.json");
    let Ok(metadata) = std::fs::symlink_metadata(&marker) else {
        return vec![crate::required_launcher::STEAM_CLIENT.to_string()];
    };
    if !metadata.is_file() || metadata.len() > 8 * 1024 * 1024 {
        return Vec::new();
    }
    std::fs::read(&marker)
        .ok()
        .and_then(|data| serde_json::from_slice::<Value>(&data).ok())
        .and_then(|value| {
            value["steam_client_versions"].as_array().map(|versions| {
                versions
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|version| version.starts_with("SteamClient") && version.len() == 14)
                    .map(str::to_string)
                    .collect()
            })
        })
        .unwrap_or_default()
}

fn package_available(config: &RuntimeConfig) -> bool {
    config
        .binary
        .metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        && config.binary.parent().is_some_and(|directory| {
            [
                "package_steam_runtime.py",
                "valve-runtime.json",
                "SHA256SUMS.json",
            ]
            .iter()
            .all(|name| directory.join(name).is_file())
        })
}

/// `package_steam_runtime.py` exit statuses (see its `EXIT_*` constants).
const EXIT_NATIVE_STALE: i32 = 3;
const EXIT_BUSY: i32 = 4;

/// Runs the bundle's setup script with `mode` (`--check`, `--native-only`, or
/// empty for full setup) and returns its exit status, `None` when killed.
async fn provision(config: &RuntimeConfig, mode: &str) -> Result<Option<i32>> {
    let bundle = config
        .binary
        .parent()
        .context("Steam runtime package is unavailable")?;
    let mut command = Command::new("python3");
    command
        .arg(bundle.join("package_steam_runtime.py"))
        .arg("--root")
        .arg(&config.root)
        .arg("--home")
        .arg(&config.home)
        .arg("--bundle")
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if !mode.is_empty() {
        command.arg(mode);
    }
    unsafe {
        command.pre_exec(|| {
            libc::umask(0o077);
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .context("Steam setup requires Python 3.10 or newer")?;
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            mygs_library::log::capture(
                stderr,
                "steam-runtime",
                "package verification",
                mygs_library::log::CaptureLimits::short_lived(),
            )
            .await;
        });
    }
    let result = tokio::time::timeout(
        Duration::from_secs(if mode.is_empty() { 600 } else { 60 }),
        child.wait(),
    )
    .await;
    match result {
        Ok(result) => Ok(result.context("Steam setup could not finish")?.code()),
        Err(_) => {
            let _ = child.kill().await;
            anyhow::bail!("Steam setup timed out. Retry setup when the connection is available")
        }
    }
}

fn response(state: &str, helper: bool, message: &str) -> Value {
    json!({"state": state, "helperAvailable": helper, "message": message})
}

/// This never loads Valve code, authenticates, or touches the owner's Steam tree.
pub async fn status() -> Value {
    queue::status(true).await
}

/// Observe setup without reattaching a recovered job.
pub async fn page_status() -> Value {
    queue::status(false).await
}

/// Called only for the user's explicit setup action. Downloads a pinned Valve
/// core into MyGS-owned data, copies verified native tools, and checks every file.
pub async fn setup() -> Result<Value> {
    queue::setup().await
}

/// Copies this MyGS build's native tools into an installed core whose tools are stale,
/// once per process, with no download; waits for the next try while the core runs.
/// Repairs the native tools of the core that the MyGS Steam state at `root` uses.
pub async fn repair_native(root: PathBuf) {
    queue::repair_native(root).await
}

pub async fn initialize() -> Result<()> {
    queue::initialize().await
}
pub async fn pause() -> Result<Value> {
    queue::control("pause").await
}
pub async fn resume() -> Result<Value> {
    queue::control("resume").await
}
pub async fn cancel() -> Result<Value> {
    queue::control("cancel").await
}
pub async fn shutdown() {
    queue::shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_client_versions_come_from_the_probe_record_and_older_markers_have_none() {
        let temporary = tempfile::tempdir().unwrap();
        let marker = temporary.path().join(".mygs-steam-runtime.json");
        // No core yet: setup installs the latest build, so the launcher needs no Steam app.
        assert_eq!(steam_client_versions(temporary.path()), ["SteamClient023"]);
        std::fs::write(&marker, r#"{"manifest_version":1745623383,"files":{}}"#).unwrap();
        assert!(steam_client_versions(temporary.path()).is_empty());
        std::fs::write(
            &marker,
            r#"{"manifest_version":1792618285,"steam_client_versions":["SteamClient022","SteamClient023","x"]}"#,
        )
        .unwrap();
        assert_eq!(
            steam_client_versions(temporary.path()),
            ["SteamClient022", "SteamClient023"]
        );
    }

    #[test]
    fn missing_payload_is_a_setup_requirement_without_creating_runtime_or_save_data() {
        let temporary = tempfile::tempdir().unwrap();
        let config = RuntimeConfig {
            binary: temporary.path().join("packaged-helper"),
            root: temporary.path().join("missing-core"),
            home: temporary.path().join("new-home"),
        };
        std::fs::write(&config.binary, "packaged helper is distinct from payload").unwrap();
        let error = require_payload(&config).unwrap_err();
        assert_eq!(
            error.downcast_ref::<crate::policy::LaunchRequirement>(),
            Some(&crate::policy::LaunchRequirement::RuntimeSetup)
        );
        assert!(!config.root.exists());
        assert!(!config.home.exists());
    }
    #[test]
    fn a_core_from_before_the_stand_in_is_installed_so_its_native_tools_get_repaired() {
        // The stand-in arrives with the native refresh; requiring it here would block that refresh.
        let temporary = tempfile::tempdir().unwrap();
        let config = RuntimeConfig {
            binary: temporary.path().join("packaged-helper"),
            root: temporary.path().join("core"),
            home: temporary.path().join("home"),
        };
        for file in [
            "linux64/steamclient.so",
            "linux32/steamclient.so",
            "ubuntu12_32/steamservice.so",
            "ubuntu12_32/steam-runtime/run.sh",
            "native/steamserviced",
            "native/libmygs-steam-bootstrap64.so",
            "native/libmygs-steam-bootstrap32.so",
            "package/steam_client_ubuntu12.manifest",
        ] {
            let path = config.root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
        assert!(require_payload(&config).is_ok());
    }
    #[test]
    fn discovers_desktop_host_and_system_package_layouts() {
        for (executable, helper) in [
            (
                "opt/mygs/mygs",
                "opt/mygs/libexec/steam-runtime/mygs-steam-runtime",
            ),
            (
                "opt/mygs/libexec/myhost",
                "opt/mygs/libexec/steam-runtime/mygs-steam-runtime",
            ),
            (
                "usr/bin/mygs",
                "usr/lib/MyGS/steam-runtime/mygs-steam-runtime",
            ),
        ] {
            let directory = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(directory.path().join(executable).parent().unwrap()).unwrap();
            let expected = directory.path().join(helper);
            std::fs::create_dir_all(expected.parent().unwrap()).unwrap();
            std::fs::write(&expected, b"fixture").unwrap();
            let actual = discover_binary(
                &directory.path().join(executable),
                &directory.path().join("home"),
            );
            assert_eq!(
                actual.canonicalize().unwrap(),
                expected.canonicalize().unwrap()
            );
        }
    }

    #[test]
    fn developer_overrides_require_absolute_paths() {
        assert!(override_path(Some("relative".into()), "fixture").is_err());
        assert!(override_path(Some("/".into()), "fixture").is_err());
        assert_eq!(
            override_path(Some("/managed/core".into()), "fixture").unwrap(),
            Some(PathBuf::from("/managed/core"))
        );
        assert!(override_path(None, "fixture").unwrap().is_none());
    }

    #[tokio::test]
    async fn provisioner_receives_literal_paths_and_check_never_becomes_setup() {
        let temporary = tempfile::tempdir().unwrap();
        let directory = temporary.path().join("bundle with spaces");
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(
            directory.join("package_steam_runtime.py"),
            r#"import json,pathlib,sys
pathlib.Path(__file__).with_name('arguments.json').write_text(json.dumps(sys.argv[1:]))
sys.exit(0 if '--check' in sys.argv else 1)
"#,
        )
        .unwrap();
        let config = RuntimeConfig {
            binary: directory.join("mygs-steam-runtime"),
            root: temporary.path().join("core; touch unexpected"),
            home: temporary.path().join("home with spaces"),
        };
        assert_eq!(provision(&config, "--check").await.unwrap(), Some(0));
        let arguments: Vec<String> =
            serde_json::from_slice(&std::fs::read(directory.join("arguments.json")).unwrap())
                .unwrap();
        assert_eq!(
            arguments,
            vec![
                "--root".to_owned(),
                config.root.to_string_lossy().into_owned(),
                "--home".to_owned(),
                config.home.to_string_lossy().into_owned(),
                "--bundle".to_owned(),
                directory.to_string_lossy().into_owned(),
                "--check".to_owned()
            ]
        );
        assert_eq!(provision(&config, "").await.unwrap(), Some(1));
        assert!(!temporary.path().join("unexpected").exists());
    }
}
