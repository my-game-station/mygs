//! A MyGS copy plays standalone beside an idle Steam app by closing the app first and
//! starting it again when the session ends. The two clients cannot share one account: the
//! core's sign-in logs the app off ("Session Replaced") and the game attaches to the app.
//! MyGS never signals Steam: it asks with `-shutdown` and waits for the recorded process.
use crate::policy::ClientCommand;
use crate::session_monitor::{CLIENT_REGISTRIES, ProcessIdentity, child, identity};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const RECORD_VERSION: u32 = 1;
const RECORD_FILE: &str = "record.json";
/// How long the Steam app may take to close, and to sign in again after its restart.
pub const WAIT: Duration = Duration::from_secs(90);
const POLL: Duration = Duration::from_millis(250);
/// The only variables of the Steam app's environment carried to its restart.
pub const CARRIED_ENV: [&str; 6] = [
    "__NV_PRIME_RENDER_OFFLOAD",
    "__GLX_VENDOR_LIBRARY_NAME",
    "__VK_LAYER_NV_optimus",
    "DRI_PRIME",
    "DISPLAY",
    "WAYLAND_DISPLAY",
];
/// StateFlags of an app Steam is downloading or updating now: UpdateRunning, UpdateStarted,
/// AddingFiles, Preallocating, Downloading, Staging and Committing.
const BUSY_FLAGS: u64 = 0x100 | 0x400 | 0x4_0000 | 0x8_0000 | 0x10_0000 | 0x20_0000 | 0x40_0000;
const STEAM_ROOTS: [&str; 3] = [
    ".local/share/Steam",
    ".steam/steam",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
];
/// One close or restore at a time in this process.
static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// `RunningAppID` of a `registry.vdf` (0 when absent); `None` for an unreadable registry.
pub fn running_app_id(registry: &[u8]) -> Option<u64> {
    let value = serde_json::Value::Object(crate::vdf::parse(registry)?);
    let value = child(&value, "Registry").unwrap_or(&value);
    let steam = ["HKCU", "Software", "Valve", "Steam"]
        .into_iter()
        .try_fold(value, child)?;
    Some(
        child(steam, "RunningAppID")
            .and_then(|id| id.as_str()?.parse().ok())
            .unwrap_or(0),
    )
}

/// An appmanifest whose StateFlags say Steam is downloading or updating that app now.
pub fn manifest_busy(manifest: &[u8]) -> bool {
    crate::vdf::parse(manifest)
        .and_then(|parsed| {
            parsed
                .get("AppState")?
                .get("StateFlags")?
                .as_str()?
                .parse::<u64>()
                .ok()
        })
        .is_some_and(|flags| flags & BUSY_FLAGS != 0)
}

fn downloading(apps: &Path) -> bool {
    apps.join("downloading")
        .read_dir()
        .is_ok_and(|mut entries| entries.next().is_some())
        || apps
            .read_dir()
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("appmanifest_")
                    && name.ends_with(".acf")
                    && mygs_library::read_limited(&entry.path()).is_some_and(|m| manifest_busy(&m))
            })
}

/// The running Steam app is idle: no game of its own (`RunningAppID`) and no download or
/// update in any of its libraries. Without a readable registry it counts as busy.
pub fn idle(home: &Path) -> bool {
    let running: Vec<u64> = CLIENT_REGISTRIES
        .iter()
        .filter_map(|relative| mygs_library::read_limited(&home.join(relative)))
        .filter_map(|registry| running_app_id(&registry))
        .collect();
    if running.is_empty() || running.iter().any(|app| *app != 0) {
        return false;
    }
    let roots: Vec<PathBuf> = STEAM_ROOTS
        .iter()
        .map(|relative| home.join(relative))
        .filter(|root| root.join("steamapps").is_dir())
        .collect();
    !crate::steam::library_roots(&roots)
        .iter()
        .any(|library| downloading(&library.join("steamapps")))
}

/// [`idle`] for this user's home.
pub fn idle_now() -> bool {
    mygs_library::home::get().home.as_deref().is_some_and(idle)
}

fn active_user(home: &Path) -> Option<String> {
    CLIENT_REGISTRIES.iter().find_map(|relative| {
        let registry = mygs_library::read_limited(&home.join(relative))?;
        let value = serde_json::Value::Object(crate::vdf::parse(&registry)?);
        let value = child(&value, "Registry").unwrap_or(&value);
        let user = [
            "HKCU",
            "Software",
            "Valve",
            "Steam",
            "ActiveProcess",
            "ActiveUser",
        ]
        .into_iter()
        .try_fold(value, child)?
        .as_str()?;
        (user.parse::<u32>().ok()? != 0).then(|| user.to_owned())
    })
}

/// The Steam app's main process: the earliest started `steam` executable of this user.
fn main_process(proc_root: &Path) -> Option<ProcessIdentity> {
    fs::read_dir(proc_root)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            if fs::read_link(entry.path().join("exe")).ok()?.file_name()? != "steam" {
                return None;
            }
            identity(proc_root, pid)
        })
        .min_by_key(|process| process.birth.parse::<u64>().unwrap_or(u64::MAX))
}

/// The installed launcher (`/usr/bin/steam`, or Flatpak's) with the user's own switches of the
/// running app; its process is the runtime's `steam` binary, which cannot start Steam itself.
fn relaunch(launcher: &ClientCommand, cmdline: &[u8]) -> Vec<String> {
    let mut argv = vec![launcher.executable.to_string_lossy().into_owned()];
    argv.extend(
        launcher
            .arguments
            .iter()
            .filter(|argument| *argument != "-silent")
            .cloned(),
    );
    argv.extend(
        cmdline
            .split(|byte| *byte == 0)
            .skip(1)
            .map(|argument| String::from_utf8_lossy(argument).into_owned())
            .filter(|argument| {
                argument.starts_with('-') && !argument.starts_with("-srt-") && argument != "-silent"
            }),
    );
    argv
}

fn carried(environ: &[u8]) -> BTreeMap<String, String> {
    environ
        .split(|byte| *byte == 0)
        .filter_map(|entry| {
            let (name, value) = std::str::from_utf8(entry).ok()?.split_once('=')?;
            CARRIED_ENV
                .contains(&name)
                .then(|| (name.to_owned(), value.to_owned()))
        })
        .collect()
}

/// What MyGS needs to start the Steam app again as it was. Host-owned, private (0600 in a 0700
/// directory), written before the shutdown and deleted once the restore is decided.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub version: u32,
    pub pid: u32,
    /// Start time of `pid` (field 22 of its `stat`).
    pub birth: String,
    pub argv: Vec<String>,
    /// Only [`CARRIED_ENV`].
    pub env: BTreeMap<String, String>,
    /// The Steam app's signed-in account id; logged only as a hash.
    pub account: Option<String>,
    /// Unix seconds.
    pub recorded: u64,
}

/// A process start; `new_session` starts the Steam app detached (setsid) for the restore.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spawn {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Added to the host's environment.
    pub env: BTreeMap<String, String>,
    pub new_session: bool,
}

/// Starts a process; tests record the request instead.
pub type Spawner = Arc<dyn Fn(&Spawn) -> anyhow::Result<()> + Send + Sync>;

/// Where the Steam app is observed and how processes start. Tests give fixtures.
#[derive(Clone)]
pub struct System {
    pub proc_root: PathBuf,
    pub home: PathBuf,
    /// The record's directory, under the host's Steam state.
    pub state: PathBuf,
    pub launcher: Option<ClientCommand>,
    pub spawn: Spawner,
}

impl System {
    pub fn host() -> anyhow::Result<Self> {
        Self::for_root(&crate::default_root()?)
    }
    /// [`Self::host`] with the MyGS Steam state at `root` (a host's own source root).
    pub fn for_root(root: &std::path::Path) -> anyhow::Result<Self> {
        use anyhow::Context;
        Ok(Self {
            proc_root: "/proc".into(),
            home: mygs_library::home::get()
                .home
                .clone()
                .context("Home directory unavailable")?,
            state: root.join("steam-app"),
            launcher: crate::policy::installed_command(),
            spawn: Arc::new(spawn),
        })
    }
    fn record_path(&self) -> PathBuf {
        self.state.join(RECORD_FILE)
    }
    fn write(&self, record: &Record) -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        mygs_runners::create_directory_no_symlinks(&self.state)?;
        fs::set_permissions(&self.state, fs::Permissions::from_mode(0o700))?;
        crate::state_files::write_json(&self.record_path(), record)
    }
    fn read(&self) -> anyhow::Result<Option<Record>> {
        crate::state_files::read_json(&self.record_path(), 64 * 1024, true)
    }
    fn remove(&self) {
        match fs::remove_file(self.record_path()) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => log(&format!("record could not be removed: {}", error.kind())),
        }
    }
    /// How long ago a pending record was written; `None` without one. An unreadable record
    /// is due at once, so its restore reports the failure.
    pub fn pending(&self) -> Option<Duration> {
        match self.read() {
            Ok(None) => None,
            Ok(Some(record)) => Some(Duration::from_secs(now().saturating_sub(record.recorded))),
            Err(_) => Some(Duration::MAX),
        }
    }
}

fn spawn(request: &Spawn) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut command = Command::new(&request.program);
    command
        .args(&request.args)
        .envs(&request.env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if request.new_session {
        // SAFETY: setsid is async-signal-safe and touches no memory of the parent.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    } else {
        command.process_group(0);
    }
    let mut child = command.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

fn log(text: &str) {
    mygs_library::log::line("steam-app", text);
}

fn account(record: &Record) -> String {
    record
        .account
        .as_deref()
        .map_or_else(|| "none".into(), mygs_library::log::account)
}

/// Record the idle Steam app, ask it to shut down and wait up to [`WAIT`] for its recorded
/// process to exit. `false` when it did not close: the record is gone and this launch plays
/// through the Steam app.
pub async fn close(system: &System) -> bool {
    let _gate = GATE.lock().await;
    let Some(process) = main_process(&system.proc_root) else {
        return true;
    };
    let Some(launcher) = system.launcher.as_ref() else {
        log("close skipped: no Steam launcher to ask");
        return false;
    };
    let directory = system.proc_root.join(process.pid.to_string());
    let record = Record {
        version: RECORD_VERSION,
        pid: process.pid,
        birth: process.birth.clone(),
        argv: relaunch(
            launcher,
            &fs::read(directory.join("cmdline")).unwrap_or_default(),
        ),
        env: carried(&fs::read(directory.join("environ")).unwrap_or_default()),
        account: active_user(&system.home),
        recorded: now(),
    };
    if let Err(error) = system.write(&record) {
        log(&format!("close skipped: record not written: {error:#}"));
        return false;
    }
    let (program, args) = crate::client::shutdown_command(launcher);
    let asked = (system.spawn)(&Spawn {
        program,
        args,
        env: BTreeMap::new(),
        new_session: false,
    });
    if let Err(error) = asked {
        system.remove();
        log(&format!("close failed: shutdown did not start: {error:#}"));
        return false;
    }
    let started = tokio::time::Instant::now();
    while identity(&system.proc_root, process.pid).as_ref() == Some(&process) {
        if started.elapsed() >= WAIT {
            system.remove();
            log("close timed out; this launch plays through the Steam app");
            return false;
        }
        tokio::time::sleep(POLL).await;
    }
    log(&format!(
        "closed for standalone play account={}",
        account(&record)
    ));
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restore {
    /// No record.
    Nothing,
    Restored,
    /// A Steam app runs already: the owner started it.
    Skipped,
    /// It did not start or sign in within [`WAIT`]; the owner is told once.
    Failed,
}

/// Start the recorded Steam app again after the session (or at host start for a leftover
/// record), then delete the record whatever the outcome. No retry.
pub async fn restore(system: &System) -> Restore {
    let _gate = GATE.lock().await;
    let record = match system.read() {
        Ok(None) => return Restore::Nothing,
        Ok(Some(record)) if record.version == RECORD_VERSION && !record.argv.is_empty() => record,
        _ => {
            system.remove();
            log("restore failed: record unreadable");
            return Restore::Failed;
        }
    };
    let outcome = restart(system, &record).await;
    system.remove();
    log(&format!(
        "restore result={} account={}",
        match outcome {
            Restore::Restored => "signed_in",
            Restore::Skipped => "skipped_running",
            _ => "failed",
        },
        account(&record)
    ));
    outcome
}

async fn restart(system: &System, record: &Record) -> Restore {
    if main_process(&system.proc_root).is_some() {
        return Restore::Skipped;
    }
    let marks = crate::session_monitor::connection_log_marks(&system.home);
    let mut args = record.argv[1..].to_vec();
    args.push("-silent".into());
    let env = record
        .env
        .iter()
        .filter(|(name, _)| CARRIED_ENV.contains(&name.as_str()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let started = (system.spawn)(&Spawn {
        program: PathBuf::from(&record.argv[0]),
        args,
        env,
        new_session: true,
    });
    if started.is_err() {
        return Restore::Failed;
    }
    let started = tokio::time::Instant::now();
    loop {
        if crate::session_monitor::client_logon_ok_since(&system.home, &marks) {
            return Restore::Restored;
        }
        if started.elapsed() >= WAIT {
            return Restore::Failed;
        }
        tokio::time::sleep(POLL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;

    const REGISTRY_IDLE: &str = r#""Registry" { "HKCU" { "Software" { "Valve" { "Steam" { "RunningAppID" "0" "ActiveProcess" { "pid" "100" "ActiveUser" "12345" } } } } } }"#;
    const REGISTRY_PLAYING: &str =
        r#""Registry" { "HKCU" { "Software" { "Valve" { "Steam" { "RunningAppID" "620" } } } } }"#;

    fn manifest(flags: u64) -> String {
        format!(r#""AppState" {{ "appid" "620" "StateFlags" "{flags}" "installdir" "Portal 2" }}"#)
    }

    /// A fake `/proc/<pid>` of the Steam app: its runtime binary, cmdline and environment.
    fn steam_process(proc_root: &Path, pid: u32, birth: u64) {
        let dir = proc_root.join(pid.to_string());
        fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(
            "/home/u/.local/share/Steam/steamrt64/steam",
            dir.join("exe"),
        )
        .unwrap();
        let stat =
            format!("{pid} (steam) S 1 {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {birth} 0 0");
        fs::write(dir.join("stat"), stat).unwrap();
        fs::write(
            dir.join("cmdline"),
            b"/home/u/.local/share/Steam/steamrt64/steam\0-srt-logger-opened\0-silent\0-nochatui\0steam://open/games\0",
        )
        .unwrap();
        fs::write(
            dir.join("environ"),
            b"HOME=/home/u\0DISPLAY=:0\0WAYLAND_DISPLAY=wayland-0\0__NV_PRIME_RENDER_OFFLOAD=1\0STEAM_TOKEN=secret\0DRI_PRIME=1\0",
        )
        .unwrap();
    }

    struct Fixture {
        _temp: tempfile::TempDir,
        system: System,
        spawned: Arc<Mutex<Vec<Spawn>>>,
    }

    /// `on_spawn` stands in for what the started process does to the fixture.
    fn fixture(on_spawn: impl Fn(&Path, &Path, &Spawn) + Send + Sync + 'static) -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let (proc_root, home) = (temp.path().join("proc"), temp.path().join("home"));
        fs::create_dir_all(&proc_root).unwrap();
        fs::create_dir_all(home.join(".steam")).unwrap();
        fs::write(home.join(".steam/registry.vdf"), REGISTRY_IDLE).unwrap();
        let spawned = Arc::new(Mutex::new(Vec::new()));
        let record = spawned.clone();
        let (seen_proc, seen_home) = (proc_root.clone(), home.clone());
        let system = System {
            proc_root,
            home,
            state: temp.path().join("config/mygs/steam/steam-app"),
            launcher: Some(ClientCommand {
                executable: "/usr/bin/steam".into(),
                arguments: vec!["-silent".into()],
            }),
            spawn: Arc::new(move |request: &Spawn| {
                record.lock().unwrap().push(request.clone());
                on_spawn(&seen_proc, &seen_home, request);
                Ok(())
            }),
        };
        Fixture {
            _temp: temp,
            system,
            spawned,
        }
    }

    fn exits(proc_root: &Path, _: &Path, request: &Spawn) {
        if request.args.contains(&"-shutdown".to_owned()) {
            fs::remove_dir_all(proc_root.join("4242")).unwrap();
        }
    }

    fn signs_in(home: &Path) {
        let logs = home.join(".local/share/Steam/logs");
        fs::create_dir_all(&logs).unwrap();
        let log = logs.join("connection_log.txt");
        let mut text = fs::read_to_string(&log).unwrap_or_default();
        text.push_str("[2026-12-11 07:36:13] [Logging On, 4, 7] [U:1:12345] RecvMsgClientLogOnResponse() : [U:1:12345] 'OK'\n");
        fs::write(log, text).unwrap();
    }

    #[test]
    fn running_app_id_reads_the_registry() {
        assert_eq!(running_app_id(REGISTRY_IDLE.as_bytes()), Some(0));
        assert_eq!(running_app_id(REGISTRY_PLAYING.as_bytes()), Some(620));
        let without = r#""Registry" { "HKCU" { "Software" { "Valve" { "Steam" { "Language" "english" } } } } }"#;
        assert_eq!(running_app_id(without.as_bytes()), Some(0));
        assert_eq!(running_app_id(b"not vdf {"), None);
    }

    #[test]
    fn manifest_state_flags_mark_downloads_and_updates_only() {
        // FullyInstalled, UpdateRequired and UpdatePaused are idle.
        for idle in [4, 4 | 2, 4 | 512] {
            assert!(!manifest_busy(manifest(idle).as_bytes()), "{idle}");
        }
        // UpdateRunning, UpdateStarted, Downloading, Staging, Committing.
        for busy in [4 | 256, 4 | 1024, 1026, 0x10_0000, 0x20_0000, 0x40_0000] {
            assert!(manifest_busy(manifest(busy).as_bytes()), "{busy}");
        }
    }

    #[test]
    fn the_steam_app_is_idle_only_without_a_game_or_a_download_in_any_library() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        assert!(!idle(home), "no registry: unknown counts as busy");
        fs::create_dir_all(home.join(".steam")).unwrap();
        fs::write(home.join(".steam/registry.vdf"), REGISTRY_PLAYING).unwrap();
        assert!(!idle(home), "playing a game of its own");
        fs::write(home.join(".steam/registry.vdf"), REGISTRY_IDLE).unwrap();
        assert!(idle(home));

        let root = home.join(".local/share/Steam/steamapps");
        let second = temp.path().join("games/SteamLibrary");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(second.join("steamapps")).unwrap();
        fs::write(root.join("appmanifest_620.acf"), manifest(4)).unwrap();
        fs::write(
            root.join("libraryfolders.vdf"),
            format!(
                r#""libraryfolders" {{ "0" {{ "path" "{}" }} }}"#,
                second.display()
            ),
        )
        .unwrap();
        assert!(idle(home));
        fs::write(
            second.join("steamapps/appmanifest_70.acf"),
            manifest(0x10_0000),
        )
        .unwrap();
        assert!(!idle(home), "downloading in a second library");
        fs::remove_file(second.join("steamapps/appmanifest_70.acf")).unwrap();
        fs::create_dir_all(root.join("downloading/70")).unwrap();
        assert!(!idle(home), "a non-empty downloading folder");
        fs::remove_dir_all(root.join("downloading/70")).unwrap();
        assert!(idle(home), "an empty downloading folder is idle");
    }

    #[tokio::test(start_paused = true)]
    async fn the_record_is_written_private_before_the_shutdown_and_only_the_recorded_pid_is_awaited()
     {
        let record_at_shutdown = Arc::new(Mutex::new(None));
        let seen = record_at_shutdown.clone();
        let state = Arc::new(Mutex::new(PathBuf::new()));
        let state_seen = state.clone();
        let fixture = fixture(move |proc_root, home, request| {
            let path = state_seen.lock().unwrap().join(RECORD_FILE);
            let mode = fs::metadata(&path).map(|m| m.permissions().mode() & 0o777);
            *seen.lock().unwrap() = Some((mode.ok(), fs::read(&path).ok()));
            exits(proc_root, home, request);
        });
        *state.lock().unwrap() = fixture.system.state.clone();
        steam_process(&fixture.system.proc_root, 4242, 500);
        // A later steam process (a game's container) is not the Steam app.
        steam_process(&fixture.system.proc_root, 99, 900);

        assert!(close(&fixture.system).await);

        let (mode, bytes) = record_at_shutdown.lock().unwrap().clone().unwrap();
        assert_eq!(mode, Some(0o600), "written before the shutdown, private");
        let dir_mode = fs::metadata(&fixture.system.state)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        let record: Record = serde_json::from_slice(&bytes.unwrap()).unwrap();
        assert_eq!((record.pid, record.birth.as_str()), (4242, "500"));
        assert_eq!(record.argv, ["/usr/bin/steam", "-nochatui"]);
        assert_eq!(
            record.env.keys().collect::<Vec<_>>(),
            [
                "DISPLAY",
                "DRI_PRIME",
                "WAYLAND_DISPLAY",
                "__NV_PRIME_RENDER_OFFLOAD"
            ],
            "only the carried variables"
        );
        assert_eq!(record.account.as_deref(), Some("12345"));
        let spawned = fixture.spawned.lock().unwrap().clone();
        assert_eq!(
            spawned,
            [Spawn {
                program: "/usr/bin/steam".into(),
                args: vec!["-shutdown".into()],
                env: BTreeMap::new(),
                new_session: false,
            }],
            "asked to shut down, never signalled"
        );
        assert!(
            fixture.system.proc_root.join("99").exists(),
            "the other steam process was not waited on"
        );
        assert!(fixture.system.pending().is_some(), "kept for the restore");
    }

    #[tokio::test(start_paused = true)]
    async fn a_shutdown_that_times_out_falls_back_and_deletes_the_record() {
        let fixture = fixture(|_, _, _| {});
        steam_process(&fixture.system.proc_root, 4242, 500);
        let started = tokio::time::Instant::now();
        assert!(!close(&fixture.system).await);
        assert!(started.elapsed() >= WAIT);
        assert_eq!(fixture.system.pending(), None);
        assert_eq!(
            fixture.spawned.lock().unwrap().len(),
            1,
            "no second ask, no kill"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_restore_starts_the_recorded_app_detached_and_deletes_the_record_once_signed_in() {
        let fixture = fixture(|proc_root, home, request| {
            exits(proc_root, home, request);
            if request.new_session {
                signs_in(home);
            }
        });
        // An earlier sign-in in the log is not this restore's.
        signs_in(&fixture.system.home);
        steam_process(&fixture.system.proc_root, 4242, 500);
        assert!(close(&fixture.system).await);
        assert_eq!(restore(&fixture.system).await, Restore::Restored);
        let spawned = fixture.spawned.lock().unwrap().clone();
        let start = &spawned[1];
        assert_eq!(start.program, PathBuf::from("/usr/bin/steam"));
        assert_eq!(start.args, ["-nochatui", "-silent"]);
        assert!(start.new_session);
        assert!(
            start
                .env
                .keys()
                .all(|name| CARRIED_ENV.contains(&name.as_str())),
            "only the allowed variables pass"
        );
        assert_eq!(fixture.system.pending(), None);
        assert_eq!(restore(&fixture.system).await, Restore::Nothing);
    }

    #[tokio::test(start_paused = true)]
    async fn a_restore_without_a_new_sign_in_fails_once_and_deletes_the_record() {
        let fixture = fixture(exits);
        // A sign-in logged before the restore does not count.
        signs_in(&fixture.system.home);
        steam_process(&fixture.system.proc_root, 4242, 500);
        assert!(close(&fixture.system).await);
        let started = tokio::time::Instant::now();
        assert_eq!(restore(&fixture.system).await, Restore::Failed);
        assert!(started.elapsed() >= WAIT);
        assert_eq!(fixture.system.pending(), None);
        assert_eq!(fixture.spawned.lock().unwrap().len(), 2, "no retry");
    }

    #[tokio::test(start_paused = true)]
    async fn a_steam_app_the_owner_started_skips_the_restore() {
        let fixture = fixture(exits);
        steam_process(&fixture.system.proc_root, 4242, 500);
        assert!(close(&fixture.system).await);
        steam_process(&fixture.system.proc_root, 5000, 800);
        assert_eq!(restore(&fixture.system).await, Restore::Skipped);
        assert_eq!(fixture.spawned.lock().unwrap().len(), 1, "nothing started");
        assert_eq!(fixture.system.pending(), None);
    }

    #[tokio::test]
    async fn an_unreadable_record_fails_once_and_is_removed() {
        let fixture = fixture(exits);
        fs::create_dir_all(&fixture.system.state).unwrap();
        let path = fixture.system.record_path();
        fs::write(&path, b"{").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fixture.system.pending(), Some(Duration::MAX));
        assert_eq!(restore(&fixture.system).await, Restore::Failed);
        assert_eq!(fixture.system.pending(), None);
    }

    #[test]
    fn nothing_here_sends_a_signal() {
        let source = include_str!("steam_app.rs");
        for call in [
            ["libc::", "kill"],
            ["SIG", "TERM"],
            ["SIG", "KILL"],
            [".kill", "("],
        ] {
            assert!(!source.contains(&call.concat()), "{}", call.concat());
        }
    }
}
