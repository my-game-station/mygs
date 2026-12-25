//! Game prerequisites (Visual C++, DirectX and similar) that Epic lists with a game.
//! Legendary records them as `prereq_info` in `installed.json`. The first launch of a
//! game that lists them installs them into its prefix once; the prefix remembers that in
//! `.mygs-prerequisites.json`, so a reset prefix installs them again and a shared prefix
//! installs a common prerequisite only once.
use crate::{
    files::{JSON_LIMIT, read_json_limited},
    types::Requirement,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Component, Path, PathBuf},
    time::Duration,
};

const MARKER: &str = ".mygs-prerequisites.json";
/// One installer. The whole preparation window is 180 seconds (`admission`).
const INSTALL_LIMIT: Duration = Duration::from_secs(150);
/// Windows installer results that mean "installed": success, restart required (3010; a
/// prefix needs no restart) and a newer version already present (1638). A Linux process
/// status keeps only the low eight bits, so Wine reports them as 194 and 102.
const ACCEPTED: [i32; 3] = [0, 3010 & 0xff, 1638 & 0xff];

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Prerequisite {
    pub name: String,
    pub keys: Vec<String>,
    pub path: PathBuf,
    pub args: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Recorded {
    #[serde(default)]
    installed: Vec<String>,
}

/// The prerequisite Legendary lists for an installed game, if any. The installer must be
/// a file inside the game folder.
pub(crate) fn listed(root: &Path, app: &str, install_dir: &Path) -> Result<Option<Prerequisite>> {
    let installed: BTreeMap<String, Value> =
        read_json_limited(&root.join("legendary/installed.json"), JSON_LIMIT)?.unwrap_or_default();
    let Some(info) = installed
        .get(app)
        .and_then(|game| game.get("prereq_info"))
        .filter(|info| info.is_object())
    else {
        return Ok(None);
    };
    let text = |key: &str| info.get(key).and_then(Value::as_str).unwrap_or_default();
    let relative = text("path").replace('\\', "/");
    if relative.is_empty() {
        return Ok(None);
    }
    let relative = Path::new(&relative);
    ensure!(
        relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
            && !relative.has_root(),
        "The Epic requirement installer path is not inside the game folder"
    );
    let path = install_dir.join(relative);
    ensure!(
        path.is_file(),
        "The Epic requirement installer is missing from the game folder"
    );
    let keys: Vec<String> = info
        .get("ids")
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let name = match text("name") {
        "" => relative
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
        name => name.to_owned(),
    };
    let args: Vec<String> = text("args").split_whitespace().map(str::to_owned).collect();
    ensure!(
        args.len() <= 16 && args.iter().all(|a| a.len() <= 256),
        "The Epic requirement installer has too many arguments"
    );
    Ok(Some(Prerequisite {
        keys: if keys.is_empty() {
            vec![name.clone()]
        } else {
            keys
        },
        name,
        path,
        args,
    }))
}

fn recorded(prefix: &Path) -> Recorded {
    read_json_limited(&prefix.join(MARKER), 1 << 20)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Whether every id of the prerequisite is already recorded in the prefix.
pub(crate) fn is_recorded(prefix: &Path, keys: &[String]) -> bool {
    let done = recorded(prefix);
    keys.iter().all(|key| done.installed.contains(key))
}

fn record(prefix: &Path, keys: &[String]) -> Result<()> {
    let mut done = recorded(prefix);
    for key in keys {
        if !done.installed.contains(key) {
            done.installed.push(key.clone());
        }
    }
    let temporary = prefix.join(format!("{MARKER}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(&serde_json::to_vec(&done)?)?;
        file.sync_all()?;
        std::fs::rename(&temporary, prefix.join(MARKER))?;
        anyhow::Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.context("Could not record the installed Epic requirement")
}

/// Install what is still missing from each prefix, in order, stopping at the first
/// failure. The failure names the requirement; the helper's output is not kept.
pub async fn install(requirements: &[Requirement]) -> Result<()> {
    install_within(requirements, INSTALL_LIMIT, None).await
}

/// `install`, ended early when `stop` turns true: the running installer's whole process
/// group is killed and the result is `Stopped`.
pub async fn install_until(
    requirements: &[Requirement],
    stop: tokio::sync::watch::Receiver<bool>,
) -> Result<()> {
    install_within(requirements, INSTALL_LIMIT, Some(stop)).await
}

/// An installer ended because the caller stopped it.
#[derive(Debug)]
pub struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Installing the Epic requirement was stopped")
    }
}

impl std::error::Error for Stopped {}

async fn install_within(
    requirements: &[Requirement],
    limit: Duration,
    stop: Option<tokio::sync::watch::Receiver<bool>>,
) -> Result<()> {
    for requirement in requirements {
        if is_recorded(&requirement.prefix, &requirement.keys) {
            continue;
        }
        mygs_library::log::line(
            "epic",
            &format!("installing requirement {}", requirement.name),
        );
        run(requirement, limit, stop.clone())
            .await
            .map_err(|error| {
                if error.is::<Stopped>() {
                    mygs_library::log::line(
                        "epic",
                        &format!("requirement {} stopped", requirement.name),
                    );
                    return error;
                }
                mygs_library::log::line(
                    "epic",
                    &format!("requirement {} failed: {error:#}", requirement.name),
                );
                anyhow::anyhow!(
                    "The Epic requirement \"{}\" could not be installed",
                    requirement.name
                )
            })?;
        record(&requirement.prefix, &requirement.keys)?;
    }
    Ok(())
}

/// Resolves once `stop` turns true; never without a receiver or once its sender is gone.
async fn stopped(stop: Option<tokio::sync::watch::Receiver<bool>>) {
    if let Some(mut stop) = stop
        && stop.wait_for(|stopped| *stopped).await.is_ok()
    {
        return;
    }
    std::future::pending().await
}

async fn run(
    requirement: &Requirement,
    limit: Duration,
    stop: Option<tokio::sync::watch::Receiver<bool>>,
) -> Result<()> {
    let mut command = tokio::process::Command::new(&requirement.executable);
    command
        .args(&requirement.args)
        .current_dir(&requirement.cwd)
        .envs(&requirement.env)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = command.spawn().context("could not start the installer")?;
    let group = child.id().map(|pid| pid as i32);
    // The installer may have started helpers: ending it ends the whole group.
    let end_group = |group: Option<i32>| {
        if let Some(group) = group {
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    };
    let status = tokio::select! {
        waited = tokio::time::timeout(limit, child.wait()) => match waited {
            Ok(status) => status?,
            Err(_) => {
                end_group(group);
                let _ = child.wait().await;
                bail!("the installer took longer than {} seconds", limit.as_secs());
            }
        },
        () = stopped(stop) => {
            end_group(group);
            let _ = child.wait().await;
            return Err(Stopped.into());
        }
    };
    let code = status.code().unwrap_or(-1);
    ensure!(
        ACCEPTED.contains(&code),
        "the installer ended with status {code}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn script(path: &Path, body: &str) {
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fn requirement(dir: &Path, name: &str, body: &str) -> Requirement {
        let installer = dir.join(format!("{name}.sh"));
        script(&installer, body);
        fs::create_dir_all(dir.join("prefix")).unwrap();
        Requirement {
            name: name.into(),
            keys: vec![format!("{name}-id")],
            prefix: dir.join("prefix"),
            // Run through /bin/sh: executing a script another test thread's fork still holds
            // open for writing fails with ETXTBSY.
            executable: "/bin/sh".into(),
            args: vec![installer.to_string_lossy().into_owned(), "/quiet".into()],
            cwd: dir.into(),
            env: BTreeMap::new(),
        }
    }

    #[test]
    fn reads_the_listed_prerequisite_and_refuses_an_installer_outside_the_game() {
        let dir = tempfile::tempdir().unwrap();
        let (root, game) = (dir.path().join("epic"), dir.path().join("game"));
        fs::create_dir_all(root.join("legendary")).unwrap();
        fs::create_dir_all(game.join("Redist")).unwrap();
        fs::write(game.join("Redist/setup.exe"), "").unwrap();
        let write = |path: &str| {
            fs::write(
                root.join("legendary/installed.json"),
                serde_json::json!({"fixture":{"prereq_info":{"ids":["vcredist"],"name":"Visual C++","path":path,"args":"/quiet /norestart"}},"plain":{"prereq_info":null}}).to_string(),
            )
            .unwrap();
        };
        write("Redist\\setup.exe");
        let found = listed(&root, "fixture", &game).unwrap().unwrap();
        assert_eq!(found.name, "Visual C++");
        assert_eq!(found.keys, ["vcredist"]);
        assert_eq!(found.path, game.join("Redist/setup.exe"));
        assert_eq!(found.args, ["/quiet", "/norestart"]);
        assert_eq!(listed(&root, "plain", &game).unwrap(), None);
        assert_eq!(listed(&root, "unknown", &game).unwrap(), None);
        for bad in ["../outside.exe", "/etc/passwd", "Redist/missing.exe"] {
            write(bad);
            assert!(listed(&root, "fixture", &game).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn installs_once_per_prefix_and_records_it() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("runs");
        let needed = requirement(
            dir.path(),
            "vcredist",
            &format!("echo \"$@\" >> {}", log.display()),
        );
        install(std::slice::from_ref(&needed)).await.unwrap();
        install(std::slice::from_ref(&needed)).await.unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), "/quiet\n");
        assert!(is_recorded(&needed.prefix, &needed.keys));
        // Another prefix has not seen it yet.
        let other = tempfile::tempdir().unwrap();
        assert!(!is_recorded(other.path(), &needed.keys));
    }

    #[tokio::test]
    async fn a_failing_installer_stops_with_its_name_and_is_not_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let ran = dir.path().join("ran");
        let failing = requirement(dir.path(), "directx", "echo secret-output >&2; exit 5");
        let after = requirement(dir.path(), "after", &format!("touch {}", ran.display()));
        let error = install(&[failing.clone(), after])
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "The Epic requirement \"directx\" could not be installed"
        );
        assert!(!is_recorded(&failing.prefix, &failing.keys));
        assert!(!ran.exists(), "later requirements wait for the failed one");
        // A restart code that means "installed" is accepted.
        let restart = requirement(dir.path(), "restart", "exit 194");
        install(std::slice::from_ref(&restart)).await.unwrap();
        assert!(is_recorded(&restart.prefix, &restart.keys));
    }

    #[tokio::test]
    async fn an_installer_that_hangs_is_ended_with_its_helpers() {
        let dir = tempfile::tempdir().unwrap();
        let hung = requirement(dir.path(), "slow", "sleep 30 & wait");
        let started = std::time::Instant::now();
        let error = install_within(
            std::slice::from_ref(&hung),
            Duration::from_millis(300),
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("\"slow\""), "{error}");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(!is_recorded(&hung.prefix, &hung.keys));
    }
}
