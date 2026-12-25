//! The host runs as the systemd user unit `mygs-host.service` when a user manager is
//! available, else as a detached process in its own session. The app connects to a
//! running host and never owns its lifetime.
use anyhow::{Context, Result, bail, ensure};
use mygs_library::layout::UNIT;
use serde_json::json;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostOwner {
    /// Started and supervised by the systemd user manager.
    Service,
    /// Started by this app without a user manager, detached from its session.
    Spawned(u32),
    /// Already running and not owned by the unit (for example left by an app that died).
    External,
}

/// The `mygs-host.service` text. The installer (`apps/desktop/tools/install.py`
/// `host_unit_text`) writes the same bytes for the same inputs. `MYGS_HOST_*` variables
/// change how the host starts and are never written.
pub(crate) fn unit_text(host: &Path, env: &[(&str, OsString)]) -> String {
    let log = mygs_library::layout::DESKTOP_DATA;
    // Quoted words are C-unescaped; `%` is a specifier everywhere, `$` expands in ExecStart.
    let quoted = |value: &str, dollar: bool| {
        let mut out = String::from("\"");
        for c in value.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '%' => out.push_str("%%"),
                '$' if dollar => out.push_str("$$"),
                '\n' => out.push_str("\\n"),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    };
    let directory = host
        .parent()
        .unwrap_or(Path::new("/"))
        .to_string_lossy()
        .replace('%', "%%");
    let mut text = format!(
        "[Unit]\nDescription=MyGS host\nStartLimitIntervalSec=60\nStartLimitBurst=5\n\n\
         [Service]\nType=simple\nExecStart={} host\nWorkingDirectory={directory}\n",
        quoted(&host.to_string_lossy(), true)
    );
    for (name, value) in env
        .iter()
        .filter(|(name, _)| !name.starts_with("MYGS_HOST_") && *name != "TMPDIR")
    {
        let line = format!("{name}={}", value.to_string_lossy());
        text += &format!("Environment={}\n", quoted(&line, false));
    }
    // The host log stays the shared diagnostic file (IF-LOG-1), not the journal.
    text += &format!(
        "Environment=\"TMPDIR=/tmp\"\nStandardOutput=append:%h/.local/share/{log}/host.log\nStandardError=append:%h/.local/share/{log}/host.log\nRestart=on-failure\nRestartSec=2\nCPUWeight=200\n"
    );
    text
}

/// The systemctl binary and the user unit directory; both injectable for tests.
pub(crate) struct Systemd {
    /// `None`: no user manager is used.
    pub systemctl: Option<PathBuf>,
    pub unit_dir: PathBuf,
}

impl Systemd {
    /// `MYGS_SYSTEMCTL` overrides the binary (empty disables systemd). The comparison
    /// instance (`MYGS_INSTANCE`) has its own host directory and never uses the unit.
    /// Tests never reach the real user manager unless they name a binary.
    fn from_env() -> Self {
        let systemctl = match std::env::var_os("MYGS_SYSTEMCTL") {
            Some(path) if path.is_empty() => None,
            Some(path) => Some(PathBuf::from(path)),
            None if cfg!(test) => None,
            None => Some(PathBuf::from("systemctl")),
        }
        .filter(|_| std::env::var_os("MYGS_INSTANCE").is_none());
        Self {
            systemctl,
            unit_dir: crate::bridge::config().join("systemd/user"),
        }
    }
    async fn run(&self, args: &[&str]) -> Result<bool> {
        let systemctl = self.systemctl.as_ref().context("systemd is unavailable")?;
        let status = tokio::process::Command::new(systemctl)
            .arg("--user")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status();
        Ok(tokio::time::timeout(SYSTEMCTL, status)
            .await
            .context("systemctl timed out")??
            .success())
    }
    async fn usable(&self) -> bool {
        self.systemctl.is_some() && self.run(&["show-environment"]).await.unwrap_or(false)
    }
    async fn active(&self) -> bool {
        self.systemctl.is_some()
            && self
                .run(&["is-active", "--quiet", UNIT])
                .await
                .unwrap_or(false)
    }
}

/// What a start needs, resolved only when no host answers.
pub(crate) struct Launch {
    pub host: PathBuf,
    pub env: Vec<(&'static str, OsString)>,
    pub log: PathBuf,
}

// The tray and desktop bridge can both manage the host in the same process.
static LIFECYCLE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const SYSTEMCTL: Duration = Duration::from_secs(30);
/// How long a started `myhost` may take to open its control socket.
const HOST_READY: Duration = Duration::from_secs(15);

/// The host this app spawned without systemd, and whether it has exited (a thread reaps it).
static SPAWNED: Mutex<Option<(u32, Arc<AtomicBool>)>> = Mutex::new(None);

async fn answers() -> bool {
    crate::bridge::control_within(json!({}), "status", Duration::from_secs(3))
        .await
        .is_ok()
}

/// Connect to a running host, else start the unit, else spawn a detached host.
pub async fn ensure_running() -> Result<HostOwner> {
    ensure_running_with(&Systemd::from_env(), || {
        let home = crate::bridge::home();
        let host = crate::bridge::host_binary(
            std::env::current_exe()?.parent().unwrap_or(Path::new("/")),
            &home,
            std::env::var_os("MYGS_HOST_BINARY").map(PathBuf::from),
        )?;
        let env = launch_env(
            &home,
            crate::bridge::EPIC_HELPER.get().map(PathBuf::as_path),
            crate::bridge::steam_helper().map(PathBuf::as_path),
        );
        Ok(Launch {
            host,
            env,
            log: crate::bridge::host_log_path(&home),
        })
    })
    .await
}

pub(crate) fn launch_env(
    home: &Path,
    epic: Option<&Path>,
    steam: Option<&Path>,
) -> Vec<(&'static str, OsString)> {
    let mut env = crate::bridge::host_spawn_env(home);
    if let Some(helper) = epic {
        env.extend(store_tool_env(helper));
    }
    if let Some(helper) = steam {
        env.push(("MYGS_STEAM_HELPER_BINARY", helper.into()));
    }
    env
}

/// Native packages place all three pinned store tools in libexec. Their provenance
/// files distinguish packaged GOG and Amazon helpers from loose legacy binaries.
fn store_tool_env(legendary: &Path) -> Vec<(&'static str, OsString)> {
    let mut env = vec![("MYGS_LEGENDARY_BINARY", legendary.into())];
    if let Some(directory) = legendary.parent() {
        for (variable, name) in [("MYGS_GOGDL_BINARY", "gogdl"), ("MYGS_NILE_BINARY", "nile")] {
            let binary = directory.join(name);
            if binary.is_file() && directory.join(format!("{name}.provenance.json")).is_file() {
                env.push((variable, binary.into()));
            }
        }
    }
    env
}

async fn ensure_running_with(
    systemd: &Systemd,
    launch: impl FnOnce() -> Result<Launch>,
) -> Result<HostOwner> {
    let _lifecycle = LIFECYCLE.lock().await;
    if answers().await {
        return Ok(if systemd.active().await {
            HostOwner::Service
        } else {
            HostOwner::External
        });
    }
    let launch = launch()?;
    ensure!(
        launch.host.is_absolute() && !launch.host.to_string_lossy().chars().any(char::is_control),
        "the host path cannot be used: {}",
        launch.host.display()
    );
    if systemd.usable().await {
        let path = systemd.unit_dir.join(UNIT);
        let text = unit_text(&launch.host, &launch.env);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            std::fs::create_dir_all(&systemd.unit_dir)?;
            let mut file = tempfile::NamedTempFile::new_in(&systemd.unit_dir)?;
            std::io::Write::write_all(&mut file, text.as_bytes())?;
            file.as_file().sync_all()?;
            file.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o644))?;
            file.persist(&path)?;
            ensure!(
                systemd.run(&["daemon-reload"]).await?,
                "systemctl --user daemon-reload failed"
            );
        }
        if !systemd.run(&["start", UNIT]).await? {
            // Five crashes in a minute stop restarts; an explicit start clears that.
            ensure!(
                systemd.run(&["reset-failed", UNIT]).await?
                    && systemd.run(&["start", UNIT]).await?,
                "systemctl --user start {} failed; see journalctl --user -u {}",
                UNIT,
                UNIT
            );
        }
        let deadline = tokio::time::Instant::now() + HOST_READY;
        while !answers().await {
            ensure!(
                tokio::time::Instant::now() < deadline,
                "host did not become ready in {} s; see journalctl --user -u {}",
                HOST_READY.as_secs(),
                UNIT
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        return Ok(HostOwner::Service);
    }
    spawn_detached(launch).await
}

async fn spawn_detached(launch: Launch) -> Result<HostOwner> {
    use std::os::unix::process::CommandExt;
    let mut command = std::process::Command::new(&launch.host);
    // Before `launch.env`, which keeps the host's own PRIME variable.
    for (name, _) in crate::webview_gpu::not_for_children() {
        command.env_remove(name);
    }
    command
        .arg("host")
        .current_dir(launch.host.parent().unwrap_or(Path::new("/")))
        .envs(launch.env.iter().map(|(k, v)| (k, v)))
        .env("TMPDIR", "/tmp");
    for name in crate::bridge::HOST_UNSET_ENV {
        command.env_remove(name);
    }
    let log = crate::log_file::sink(&launch.log, true);
    let log_out = log.as_ref().and_then(|f| f.try_clone().ok());
    command
        .stdin(Stdio::null())
        .stdout(log_out.map_or_else(Stdio::null, Stdio::from))
        .stderr(log.map_or_else(Stdio::null, Stdio::from));
    // SAFETY: setsid is async-signal-safe. The host leads its own session so the
    // window's session and signals never reach it.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    let pid = child.id();
    let exited = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    {
        let exited = exited.clone();
        std::thread::spawn(move || {
            let status = child.wait();
            exited.store(true, Ordering::SeqCst);
            let _ = tx.send(status);
        });
    }
    *SPAWNED.lock().unwrap_or_else(|e| e.into_inner()) = Some((pid, exited.clone()));
    let deadline = tokio::time::Instant::now() + HOST_READY;
    loop {
        if answers().await {
            return Ok(HostOwner::Spawned(pid));
        }
        if let Ok(status) = rx.try_recv() {
            bail!(
                "host exited during startup ({}); see {}",
                status.map_or_else(|e| e.to_string(), |s| s.to_string()),
                launch.log.display()
            );
        }
        if tokio::time::Instant::now() >= deadline {
            // Never keep a host that did not become ready.
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            bail!(
                "host did not become ready in {} s; see {}",
                HOST_READY.as_secs(),
                launch.log.display()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Stop the host, whoever started it: `shutdown`, wait for the socket to close, then stop
/// the unit (so nothing restarts) or wait for the spawned process. Nothing running is fine.
pub async fn stop(timeout: Duration) -> Result<()> {
    stop_with(&Systemd::from_env(), timeout).await
}

async fn stop_with(systemd: &Systemd, timeout: Duration) -> Result<()> {
    let _lifecycle = LIFECYCLE.lock().await;
    let deadline = tokio::time::Instant::now() + timeout;
    if answers().await {
        let request = crate::bridge::control_within(
            json!({}),
            "shutdown",
            timeout.min(Duration::from_secs(30)),
        )
        .await;
        while answers().await {
            if tokio::time::Instant::now() >= deadline {
                request.context("host did not accept shutdown")?;
                bail!("host did not stop in {} s; retry", timeout.as_secs());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    if systemd.systemctl.is_some() && systemd.unit_dir.join(UNIT).exists() {
        // Best effort: an inactive or unloaded unit is already stopped.
        let _ = systemd.run(&["stop", UNIT]).await;
    }
    let spawned = SPAWNED.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((pid, exited)) = spawned {
        while !exited.load(Ordering::SeqCst) {
            if tokio::time::Instant::now() >= deadline {
                *SPAWNED.lock().unwrap_or_else(|e| e.into_inner()) = Some((pid, exited));
                bail!("host process {pid} has not exited; retry");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A stand-in `myhost host`: answers `status` and `shutdown` on control.sock,
    /// records `pid sid` in `<dir>/host-<pid>`, exits after `shutdown`.
    const STUB: &str = r#"#!/usr/bin/python3
import json,os,pathlib,socket
root=pathlib.Path(__file__).parent
(root/('host-%d'%os.getpid())).write_text('%d %d'%(os.getpid(),os.getsid(0)))
folder=pathlib.Path(os.environ['XDG_RUNTIME_DIR'])/'SOCKETS'
folder.mkdir(mode=0o700,exist_ok=True)
server=socket.socket(socket.AF_UNIX);server.bind(str(folder/'control.sock'));os.chmod(folder/'control.sock',0o600);server.listen()
while True:
 conn,_=server.accept()
 with conn:
  request=json.loads(conn.makefile('rb').readline())
  data=json.dumps({'ok':True,'stop_after_game':False}).encode()
  conn.sendall(json.dumps({'status':200,'content_type':'application/json','length':len(data)}).encode()+b'\n'+data)
 if request['type']=='shutdown':break
server.close();(folder/'control.sock').unlink()
"#;

    struct Fixture {
        dir: tempfile::TempDir,
        _env: std::sync::MutexGuard<'static, ()>,
    }
    impl Fixture {
        fn new() -> Self {
            let env = crate::bridge::tests::lock_env();
            let dir = tempfile::tempdir_in("/tmp").unwrap();
            std::fs::create_dir(dir.path().join("run")).unwrap();
            std::fs::set_permissions(
                dir.path().join("run"),
                std::fs::Permissions::from_mode(0o700),
            )
            .unwrap();
            // SAFETY: serialised by `lock_env`.
            unsafe {
                std::env::set_var("XDG_RUNTIME_DIR", dir.path().join("run"));
                std::env::remove_var("MYGS_INSTANCE");
            }
            let stub = dir.path().join("myhost");
            std::fs::write(
                &stub,
                STUB.replace("SOCKETS", crate::instance().unwrap().daemon_directory),
            )
            .unwrap();
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self { dir, _env: env }
        }
        fn path(&self) -> &Path {
            self.dir.path()
        }
        /// Every stub this fixture started, wherever it is in its life.
        fn hosts(&self) -> Vec<i32> {
            std::fs::read_dir(self.path())
                .unwrap()
                .flatten()
                .filter_map(|e| e.file_name().to_str()?.strip_prefix("host-")?.parse().ok())
                .collect()
        }
        /// A fake `systemctl` that records its arguments; `start` launches the stub.
        fn systemd(&self) -> Systemd {
            let root = self.path();
            let script = root.join("systemctl");
            std::fs::write(
                &script,
                format!(
                    r#"#!/bin/sh
d='{}'
echo "$*" >> "$d/systemctl.log"
case "$*" in
"--user show-environment") exit 0 ;;
"--user is-active --quiet {unit}") [ -e "$d/active" ]; exit $? ;;
"--user start {unit}") touch "$d/active"; setsid "$d/myhost" host </dev/null >/dev/null 2>&1 & exit 0 ;;
"--user stop {unit}") rm -f "$d/active"; exit 0 ;;
esac
exit 0
"#,
                    root.display(),
                    unit = UNIT
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            Systemd {
                systemctl: Some(script),
                unit_dir: root.join("config/systemd/user"),
            }
        }
        fn launch(&self) -> Launch {
            Launch {
                host: self.path().join("myhost"),
                env: vec![("XDG_CACHE_HOME", "/c".into())],
                log: self.path().join("data/host.log"),
            }
        }
        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(self.path().join("systemctl.log"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            // A failed test must not leave a stub host behind.
            for pid in self.hosts() {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
    }

    async fn answers_now() -> bool {
        crate::bridge::control_within(json!({}), "status", Duration::from_secs(2))
            .await
            .is_ok()
    }

    #[test]
    fn unit_text_quotes_paths_and_carries_the_host_environment() {
        let host = Path::new("/home/a b/50%\"$x\\/myhost");
        let home = tempfile::tempdir().unwrap();
        let mut env = crate::bridge::host_spawn_env(home.path());
        env.push(("MYGS_LEGENDARY_BINARY", "/opt/le gendary".into()));
        env.push(("MYGS_HOST_SYSTEMCTL", "/bad".into()));
        let text = unit_text(host, &env);
        assert!(
            text.contains("\nExecStart=\"/home/a b/50%%\\\"$$x\\\\/myhost\" host\n"),
            "{text}"
        );
        assert!(
            text.contains("\nWorkingDirectory=/home/a b/50%%\"$x\\\n"),
            "{text}"
        );
        for line in [
            "Environment=\"__NV_PRIME_RENDER_OFFLOAD=1\"",
            "Environment=\"__VK_LAYER_NV_optimus=NVIDIA_only\"",
            "Environment=\"MYGS_LEGENDARY_BINARY=/opt/le gendary\"",
            "Environment=\"TMPDIR=/tmp\"",
            "Restart=on-failure",
            "StandardError=append:%h/.local/share/mygs-desktop/host.log",
            "RestartSec=2",
            "CPUWeight=200",
            "StartLimitIntervalSec=60",
            "StartLimitBurst=5",
        ] {
            assert!(text.lines().any(|l| l == line), "{line} missing:\n{text}");
        }
        assert!(!text.contains("MYGS_HOST_"), "{text}");
    }

    #[test]
    fn only_packaged_store_tools_reach_the_unit() {
        let dir = tempfile::tempdir().unwrap();
        let legendary = dir.path().join("legendary");
        // An older install's gogdl and nile beside it are not used.
        for tool in ["gogdl", "nile"] {
            std::fs::write(dir.path().join(tool), "").unwrap();
        }
        assert_eq!(
            store_tool_env(&legendary),
            [("MYGS_LEGENDARY_BINARY", legendary.as_os_str().to_owned())]
        );
        for tool in ["gogdl", "nile"] {
            std::fs::write(dir.path().join(format!("{tool}.provenance.json")), "").unwrap();
        }
        let env = store_tool_env(&legendary);
        assert_eq!(
            env[1],
            ("MYGS_GOGDL_BINARY", dir.path().join("gogdl").into())
        );
        assert_eq!(env[2], ("MYGS_NILE_BINARY", dir.path().join("nile").into()));
    }

    #[test]
    fn installer_writes_the_same_unit() {
        let script = r#"
import ast,pathlib,sys
installer=pathlib.Path(sys.argv[1])
sys.path.insert(0,str(installer.parent))
from install_layout import host_cache
names={'host_spawn_env','host_unit_text'}
body=[n for n in ast.parse(installer.read_text()).body if getattr(n,'name',None) in names]
ns={'Path':pathlib.Path,'host_cache':host_cache}
exec(compile(ast.Module(body=body,type_ignores=[]),'install.py','exec'),ns)
home=pathlib.Path(sys.argv[2])
env=ns['host_spawn_env'](home)+[
    ('MYGS_LEGENDARY_BINARY',str(home/'libexec/legendary')),
    ('MYGS_STEAM_HELPER_BINARY',str(home/'libexec/mygs-steam-helper')),
]
sys.stdout.write(ns['host_unit_text'](home/'myhost',env))
"#;
        {
            let home = tempfile::tempdir().unwrap();
            let output = std::process::Command::new("python3")
                .arg("-B")
                .arg("-c")
                .arg(script)
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../apps/desktop/tools/install.py"
                ))
                .arg(home.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );

            let cache = home.path().join(".local/opt/mygs/cache");
            let mut env = crate::bridge::host_spawn_env(home.path());
            env.extend([
                (
                    "MYGS_LEGENDARY_BINARY",
                    home.path().join("libexec/legendary").into(),
                ),
                (
                    "MYGS_STEAM_HELPER_BINARY",
                    home.path().join("libexec/mygs-steam-helper").into(),
                ),
            ]);
            let text = unit_text(&home.path().join("myhost"), &env);
            for (name, path) in [
                ("XDG_CACHE_HOME", cache.clone()),
                ("__GL_SHADER_DISK_CACHE_PATH", cache.join("nvidia/GLCache")),
                ("CUDA_CACHE_PATH", cache.join("ComputeCache")),
                ("MESA_SHADER_CACHE_DIR", cache),
            ] {
                assert!(
                    text.lines()
                        .any(|line| line == format!("Environment=\"{name}={}\"", path.display()))
                );
            }
            assert_eq!(String::from_utf8(output.stdout).unwrap(), text);
        }
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn starts_the_unit_once_and_waits_for_control() {
        let f = Fixture::new();
        let systemd = f.systemd();
        let owner = ensure_running_with(&systemd, || Ok(f.launch()))
            .await
            .unwrap();
        assert_eq!(owner, HostOwner::Service);
        assert!(answers_now().await);
        let unit_file = systemd.unit_dir.join(UNIT);
        assert_eq!(
            std::fs::read_to_string(&unit_file).unwrap(),
            unit_text(&f.launch().host, &f.launch().env)
        );
        assert_eq!(
            f.calls(),
            [
                "--user show-environment".to_string(),
                "--user daemon-reload".to_string(),
                format!("--user start {}", UNIT)
            ]
        );
        // Running: reported, not started again, unit not rewritten.
        let again = ensure_running_with(&systemd, || bail!("must not resolve a launch"))
            .await
            .unwrap();
        assert_eq!(again, HostOwner::Service);
        assert_eq!(
            f.calls()
                .iter()
                .filter(|c| c.contains(" start ") || c.contains("daemon-reload"))
                .count(),
            2
        );
        stop_with(&systemd, Duration::from_secs(10)).await.unwrap();
        assert!(!answers_now().await);
        assert_eq!(*f.calls().last().unwrap(), format!("--user stop {}", UNIT));
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn unchanged_unit_is_not_rewritten_or_reloaded() {
        let f = Fixture::new();
        let systemd = f.systemd();
        std::fs::create_dir_all(&systemd.unit_dir).unwrap();
        std::fs::write(
            systemd.unit_dir.join(UNIT),
            unit_text(&f.launch().host, &f.launch().env),
        )
        .unwrap();
        ensure_running_with(&systemd, || Ok(f.launch()))
            .await
            .unwrap();
        assert!(!f.calls().iter().any(|c| c.contains("daemon-reload")));
        stop_with(&systemd, Duration::from_secs(10)).await.unwrap();
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn without_systemd_the_host_is_spawned_in_its_own_session() {
        let f = Fixture::new();
        let systemd = Systemd {
            systemctl: Some(f.path().join("missing-systemctl")),
            unit_dir: f.path().join("config/systemd/user"),
        };
        let owner = ensure_running_with(&systemd, || Ok(f.launch()))
            .await
            .unwrap();
        let HostOwner::Spawned(pid) = owner else {
            panic!("{owner:?}")
        };
        let ids = std::fs::read_to_string(f.path().join(format!("host-{pid}"))).unwrap();
        assert_eq!(
            ids,
            format!("{pid} {pid}"),
            "host must lead its own session"
        );
        assert_ne!(unsafe { libc::getsid(0) } as u32, pid);
        assert!(!systemd.unit_dir.join(UNIT).exists());
        stop_with(&systemd, Duration::from_secs(10)).await.unwrap();
        assert!(!answers_now().await);
        assert_ne!(unsafe { libc::kill(pid as i32, 0) }, 0, "host still runs");
    }

    /// Observed on 11 November: the app died, its host kept running, `mygs --quit` saw no
    /// instance. A new app must find that host, never start a second one, and stop it.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn orphaned_host_is_external_and_exit_stops_it() {
        let f = Fixture::new();
        let systemd = f.systemd();
        let mut orphan = std::process::Command::new(f.path().join("myhost"))
            .arg("host")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !answers_now().await {
            assert!(tokio::time::Instant::now() < deadline, "fixture not ready");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let owner = ensure_running_with(&systemd, || bail!("must not resolve a launch"))
            .await
            .unwrap();
        assert_eq!(owner, HostOwner::External);
        assert!(
            !f.calls().iter().any(|c| c.contains("start")),
            "{:?}",
            f.calls()
        );
        stop_with(&systemd, Duration::from_secs(10)).await.unwrap();
        assert!(orphan.wait().unwrap().success());
        assert!(!answers_now().await);
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn stop_waits_for_a_host_that_is_still_starting() {
        let f = Fixture::new();
        let systemd = Systemd {
            systemctl: None,
            unit_dir: f.path().join("config/systemd/user"),
        };
        let (started, stopped) = tokio::join!(
            ensure_running_with(&systemd, || Ok(f.launch())),
            stop_with(&systemd, Duration::from_secs(5)),
        );
        let running = answers_now().await;
        if running {
            stop_with(&systemd, Duration::from_secs(5)).await.unwrap();
        }
        started.unwrap();
        stopped.unwrap();
        assert!(
            !running,
            "the pending start left the host running after stop"
        );
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn stop_is_safe_when_nothing_runs() {
        let f = Fixture::new();
        let systemd = f.systemd();
        stop_with(&systemd, Duration::from_secs(5)).await.unwrap();
        assert!(!f.calls().iter().any(|c| c.contains("stop")));
    }
}
