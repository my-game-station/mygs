//! Keeps the standalone core on Valve's latest build. The host asks at start and every
//! 12 hours. Setup stages the latest build beside the current one and runs the core's interface
//! probe on it; the build becomes current only while no game runs and no core is in use, and the
//! previous build is kept. A build that then fails to start is refused and the previous one restored.
use super::RuntimeConfig;
use anyhow::{Context, Result, bail};
use std::{future::Future, path::Path, pin::Pin, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command};

/// How often the host asks for the latest build.
pub const PERIOD: Duration = Duration::from_secs(12 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The standalone core is not set up: nothing to keep current.
    NotSetUp,
    /// The current build is Valve's latest.
    Current,
    /// Valve's latest build failed the probe or its first start before; it is not used.
    Refused,
    /// A game is running or a core is in use: ask again soon.
    Deferred,
    /// The latest build is current and started.
    Updated,
    /// The latest build did not start; the previous build is current again.
    RolledBack,
}

/// What starting the core on the new build showed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Started,
    /// Another core took the lock first: this says nothing about the build.
    Busy,
    Failed,
}

type Ask<T> = Pin<Box<dyn Future<Output = T> + Send>>;
/// Whether no game runs and no host operation is active, asked by the host.
pub type Idle = Box<dyn Fn() -> Ask<bool> + Send + Sync>;

/// One check with the real setup tool, core and locks.
pub async fn check(idle: Idle) -> Result<Outcome> {
    let config = RuntimeConfig::from_env()?;
    let runtime = mygs_library::home::get().runtime()?.to_path_buf();
    let (tool_config, start_config) = (config.clone(), config.clone());
    check_with(
        &config,
        &runtime,
        &*idle,
        &move |mode| {
            let config = tool_config.clone();
            Box::pin(async move { tool(&config, mode).await })
        },
        &move || {
            let config = start_config.clone();
            Box::pin(async move { start(&config).await })
        },
    )
    .await
}

pub(crate) async fn check_with(
    config: &RuntimeConfig,
    runtime: &Path,
    idle: &(dyn Fn() -> Ask<bool> + Send + Sync),
    tool: &(dyn Fn(&'static str) -> Ask<Result<String>> + Send + Sync),
    start: &(dyn Fn() -> Ask<Start> + Send + Sync),
) -> Result<Outcome> {
    if !super::package_available(config) || super::require_payload(config).is_err() {
        return Ok(Outcome::NotSetUp);
    }
    if !idle().await {
        return Ok(Outcome::Deferred);
    }
    match tool("--update").await?.as_str() {
        "current" => return Ok(Outcome::Current),
        "refused" => return Ok(Outcome::Refused),
        "staged" => {}
        other => bail!("Steam core update gave an unknown result: {other}"),
    }
    // The download can take minutes: check again right before the switch.
    if !idle().await {
        return Ok(Outcome::Deferred);
    }
    {
        let Ok(_lock) = crate::core_login_state::global_lock(runtime) else {
            return Ok(Outcome::Deferred);
        };
        tool("--switch").await?;
    }
    match start().await {
        Start::Started => Ok(Outcome::Updated),
        Start::Busy => {
            mygs_library::log::line(
                "steam",
                "core update switched; start check skipped, core busy",
            );
            Ok(Outcome::Updated)
        }
        Start::Failed => {
            tool("--rollback").await?;
            Ok(Outcome::RolledBack)
        }
    }
}

/// Runs one setup mode and returns its one-word result.
async fn tool(config: &RuntimeConfig, mode: &str) -> Result<String> {
    let bundle = config
        .binary
        .parent()
        .context("Steam runtime package unavailable")?;
    let mut command = Command::new("python3");
    command
        .arg(bundle.join("package_steam_runtime.py"))
        .arg("--root")
        .arg(&config.root)
        .arg("--home")
        .arg(&config.home)
        .arg("--bundle")
        .arg(bundle)
        .arg(mode)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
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
                "core update",
                mygs_library::log::CaptureLimits::short_lived(),
            )
            .await;
        });
    }
    let mut stdout = child
        .stdout
        .take()
        .context("Steam setup output unavailable")?;
    // A new build is a few hundred megabytes; a switch or rollback is two renames.
    let limit = Duration::from_secs(if mode == "--update" { 1800 } else { 120 });
    let run = async {
        let mut output = String::new();
        (&mut stdout).take(4096).read_to_string(&mut output).await?;
        let status = child.wait().await?;
        anyhow::Ok((status, output))
    };
    let (status, output) = tokio::time::timeout(limit, run)
        .await
        .context("Steam core update timed out")??;
    anyhow::ensure!(status.success(), "Steam core update failed ({mode})");
    Ok(output.lines().last().unwrap_or("").trim().to_string())
}

/// Starts the core on the current build, asks its status and stops it.
async fn start(config: &RuntimeConfig) -> Start {
    let mut runtime = match super::super::Runtime::spawn(config).await {
        Ok(runtime) => runtime,
        Err(error) => return failed(&error),
    };
    let result = runtime.request("status", serde_json::json!({})).await;
    runtime.stop().await;
    match result {
        Ok(status) if status["ready"] == true => Start::Started,
        Ok(_) => Start::Failed,
        Err(error) => failed(&error),
    }
}

fn failed(error: &anyhow::Error) -> Start {
    if format!("{error:#}").contains("steam_core_busy") {
        return Start::Busy;
    }
    mygs_library::log::line(
        "steam",
        &format!("core update start check failed: {error:#}"),
    );
    Start::Failed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A set-up runtime: the package files and the core's minimum layout.
    fn installed(base: &Path) -> RuntimeConfig {
        let bundle = base.join("bundle");
        std::fs::create_dir_all(&bundle).unwrap();
        for name in [
            "package_steam_runtime.py",
            "valve-runtime.json",
            "SHA256SUMS.json",
        ] {
            std::fs::write(bundle.join(name), "").unwrap();
        }
        let binary = bundle.join("mygs-steam-runtime");
        std::fs::write(&binary, "").unwrap();
        std::fs::set_permissions(&binary, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        let root = base.join("runtime");
        for file in [
            "linux64/steamclient.so",
            "linux32/steamclient.so",
            "ubuntu12_32/steamservice.so",
            "ubuntu12_32/steam-runtime/run.sh",
            "native/steamserviced",
            "native/libmygs-steam-bootstrap64.so",
            "native/libmygs-steam-bootstrap32.so",
            "native/sdk64/steamclient.so",
            "package/steam_client_ubuntu12.manifest",
        ] {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), "").unwrap();
        }
        RuntimeConfig {
            binary,
            root,
            home: base.join("home"),
        }
    }

    async fn run(
        config: &RuntimeConfig,
        runtime: &Path,
        idle: &[bool],
        update: &str,
        started: Start,
    ) -> (Outcome, Vec<String>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let answers = Arc::new(Mutex::new(idle.to_vec()));
        let update = update.to_string();
        let (tool_calls, start_calls) = (calls.clone(), calls.clone());
        let outcome = check_with(
            config,
            runtime,
            &move || {
                let idle = answers.lock().unwrap().remove(0);
                Box::pin(async move { idle })
            },
            &move |mode| {
                tool_calls.lock().unwrap().push(mode.to_string());
                let reply = if mode == "--update" {
                    update.clone()
                } else {
                    String::new()
                };
                Box::pin(async move { Ok(reply) })
            },
            &move || {
                start_calls.lock().unwrap().push("start".into());
                Box::pin(async move { started })
            },
        )
        .await
        .unwrap();
        let calls = calls.lock().unwrap().clone();
        (outcome, calls)
    }

    #[tokio::test]
    async fn an_update_switches_only_when_idle_and_rolls_back_a_build_that_fails_to_start() {
        let temp = tempfile::tempdir().unwrap();
        let runtime = temp.path().join("run");
        std::fs::create_dir(&runtime).unwrap();
        std::fs::set_permissions(
            &runtime,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        let config = installed(temp.path());
        let missing = RuntimeConfig {
            root: temp.path().join("missing"),
            ..config.clone()
        };
        assert_eq!(
            run(&missing, &runtime, &[true], "staged", Start::Started).await,
            (Outcome::NotSetUp, vec![])
        );
        assert_eq!(
            run(&config, &runtime, &[false], "staged", Start::Started).await,
            (Outcome::Deferred, vec![])
        );
        assert_eq!(
            run(&config, &runtime, &[true], "current", Start::Started).await,
            (Outcome::Current, vec!["--update".into()])
        );
        assert_eq!(
            run(&config, &runtime, &[true], "refused", Start::Started).await,
            (Outcome::Refused, vec!["--update".into()])
        );
        // A game started during the download: the staged build waits.
        assert_eq!(
            run(&config, &runtime, &[true, false], "staged", Start::Started).await,
            (Outcome::Deferred, vec!["--update".into()])
        );
        assert_eq!(
            run(&config, &runtime, &[true, true], "staged", Start::Started).await,
            (
                Outcome::Updated,
                vec!["--update".into(), "--switch".into(), "start".into()]
            )
        );
        assert_eq!(
            run(&config, &runtime, &[true, true], "staged", Start::Failed).await,
            (
                Outcome::RolledBack,
                vec![
                    "--update".into(),
                    "--switch".into(),
                    "start".into(),
                    "--rollback".into()
                ]
            )
        );
        // A running core holds the lock: never switch under it.
        let _core = crate::core_login_state::global_lock(&runtime).unwrap();
        assert_eq!(
            run(&config, &runtime, &[true, true], "staged", Start::Started).await,
            (Outcome::Deferred, vec!["--update".into()])
        );
    }
}
