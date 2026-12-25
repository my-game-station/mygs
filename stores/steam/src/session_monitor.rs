//! Observe the backend chosen for one admitted attempt. Never start, stop or switch clients.
use crate::policy::Backend;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProcessIdentity {
    pub(crate) pid: u32,
    pub(crate) birth: String,
}
pub(crate) fn identity(proc_root: &Path, pid: u32) -> Option<ProcessIdentity> {
    let path = proc_root.join(pid.to_string());
    if fs::metadata(&path).ok()?.uid() != unsafe { libc::geteuid() } {
        return None;
    }
    let text = fs::read_to_string(path.join("stat")).ok()?;
    let fields = text
        .rsplit_once(") ")?
        .1
        .split_whitespace()
        .collect::<Vec<_>>();
    if matches!(fields.first().copied(), Some("Z" | "X")) {
        return None;
    }
    Some(ProcessIdentity {
        pid,
        birth: fields.get(19)?.to_string(),
    })
}
fn official(proc_root: &Path) -> Option<ProcessIdentity> {
    fs::read_dir(proc_root).ok()?.flatten().find_map(|entry| {
        let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
        if fs::read_link(entry.path().join("exe")).ok()?.file_name()? != "steam" {
            return None;
        }
        identity(proc_root, pid)
    })
}
pub(crate) fn child<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    value
        .as_object()?
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}
pub(crate) const CLIENT_REGISTRIES: [&str; 4] = [
    ".steam/registry.vdf",
    ".local/share/Steam/registry.vdf",
    ".var/app/com.valvesoftware.Steam/.steam/registry.vdf",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam/registry.vdf",
];
const CLIENT_CONNECTION_LOGS: [&str; 2] = [
    ".local/share/Steam/logs/connection_log.txt",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam/logs/connection_log.txt",
];
/// The newest connection state Steam logged, as in `[time] [Logged On, 4, 7] ...`.
fn last_connection_state(log: &[u8]) -> Option<String> {
    String::from_utf8_lossy(log).lines().rev().find_map(|line| {
        let rest = line.strip_prefix('[')?.split_once("] [")?.1;
        let state = rest.split_once(',')?.0;
        (!state.contains(']')).then(|| state.to_owned())
    })
}
/// Where each connection log ends now. A client started after this writes its states past
/// these marks, so states before them belong to an earlier run.
pub(crate) type LogMarks = [u64; CLIENT_CONNECTION_LOGS.len()];
pub(crate) fn connection_log_marks(home: &Path) -> LogMarks {
    CLIENT_CONNECTION_LOGS.map(|relative| {
        fs::metadata(home.join(relative))
            .map(|m| m.len())
            .unwrap_or(0)
    })
}
/// The last `limit` bytes of a log, and only those written after `mark` when one is given.
/// A log shorter than its mark was rotated, so all of it is new.
fn tail(path: &Path, limit: u64, mark: Option<u64>) -> Option<Vec<u8>> {
    use std::io::{Seek, SeekFrom};
    let mut file = fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let mark = mark.filter(|mark| *mark <= length).unwrap_or(0);
    file.seek(SeekFrom::Start(length.saturating_sub(limit).max(mark)))
        .ok()?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ClientSignInState {
    LoggedOff,
    Connecting,
}
/// The latest state for a remembered account (`[U:1:<id>]`, id not 0) that has yet to sign in.
/// With `since`, only states written after those marks count.
pub(crate) fn client_sign_in_state(
    home: &Path,
    since: Option<&LogMarks>,
) -> Option<ClientSignInState> {
    CLIENT_CONNECTION_LOGS
        .iter()
        .enumerate()
        .find_map(|(index, relative)| {
            let log = tail(
                &home.join(relative),
                64 * 1024,
                since.map(|marks| marks[index]),
            )?;
            let text = String::from_utf8_lossy(&log);
            let (line, state) = text.lines().rev().find_map(|line| {
                let (_, rest) = line.strip_prefix('[')?.split_once("] [")?;
                let (state, _) = rest.split_once(',')?;
                Some((line, state))
            })?;
            let (_, account) = line.split_once("[U:1:")?;
            let (id, message) = account.split_once(']')?;
            match (state, id.parse::<u64>().ok()?) {
                (_, 0) => None,
                ("Logged Off", _) if message.contains("LogOn() called") => {
                    Some(ClientSignInState::Connecting)
                }
                ("Logged Off", _) => Some(ClientSignInState::LoggedOff),
                ("Connecting", _) => Some(ClientSignInState::Connecting),
                _ => None,
            }
        })
}
/// A sign-in the official client logged after `since` (`LogOnResponse() ... 'OK'`): new lines only.
pub(crate) fn client_logon_ok_since(home: &Path, since: &LogMarks) -> bool {
    CLIENT_CONNECTION_LOGS
        .iter()
        .enumerate()
        .any(|(index, relative)| {
            tail(&home.join(relative), 64 * 1024, Some(since[index])).is_some_and(|log| {
                String::from_utf8_lossy(&log)
                    .lines()
                    .any(|line| line.contains("LogOnResponse()") && line.ends_with("'OK'"))
            })
        })
}
/// The official client has signed in: `ActiveProcess/ActiveUser` is non-zero (R2-F8), or,
/// for client builds that no longer write it, its connection log last reports Logged On.
/// Callers check that the client is running, so a log left by a crashed client is not trusted alone.
/// With `since` (a client the caller has just started), only a state logged after those marks
/// counts: the registry and the older log lines still describe the previous run.
pub(crate) fn client_logged_on(home: &Path, since: Option<&LogMarks>) -> bool {
    CLIENT_CONNECTION_LOGS
        .iter()
        .enumerate()
        .any(|(index, relative)| {
            tail(
                &home.join(relative),
                64 * 1024,
                since.map(|marks| marks[index]),
            )
            .and_then(|log| last_connection_state(&log))
            .is_some_and(|state| state == "Logged On")
        })
        || since.is_none()
            && CLIENT_REGISTRIES.iter().any(|relative| {
                mygs_library::read_limited(&home.join(relative))
                    .and_then(|bytes| crate::vdf::parse(&bytes))
                    .map(serde_json::Value::Object)
                    .is_some_and(|value| {
                        let value = child(&value, "Registry").unwrap_or(&value);
                        [
                            "HKCU",
                            "Software",
                            "Valve",
                            "Steam",
                            "ActiveProcess",
                            "ActiveUser",
                        ]
                        .into_iter()
                        .try_fold(value, child)
                        .and_then(|user| user.as_str()?.parse::<u32>().ok())
                        .is_some_and(|user| user != 0)
                    })
            })
}
fn descendant(proc_root: &Path, mut pid: u32, owner: &ProcessIdentity) -> bool {
    for _ in 0..16 {
        if pid == owner.pid {
            return identity(proc_root, pid).as_ref() == Some(owner);
        }
        if identity(proc_root, pid).is_none() {
            return false;
        }
        let Ok(stat) = fs::read_to_string(proc_root.join(pid.to_string()).join("stat")) else {
            return false;
        };
        let Some(parent) = stat
            .rsplit_once(") ")
            .and_then(|(_, v)| v.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
        else {
            return false;
        };
        if parent <= 1 || parent == pid {
            return false;
        }
        pid = parent;
    }
    false
}
fn playing_account(proc_root: &Path, home: &Path, process: &ProcessIdentity) -> Option<String> {
    for relative in CLIENT_REGISTRIES {
        let path = home.join(relative);
        let Some(bytes) = mygs_library::read_limited(&path) else {
            continue;
        };
        let Some(value) = crate::vdf::parse(&bytes) else {
            continue;
        };
        let value = serde_json::Value::Object(value);
        let found = (|| {
            let value = child(&value, "Registry").unwrap_or(&value);
            let active = ["HKCU", "Software", "Valve", "Steam", "ActiveProcess"]
                .into_iter()
                .try_fold(value, child)?;
            if child(active, "pid")?.as_str()?.parse::<u32>().ok()? != process.pid {
                return None;
            }
            let account = child(active, "ActiveUser")?.as_str()?.parse::<u32>().ok()?;
            if account == 0 {
                return None;
            }
            Some((76561197960265728u64 + account as u64).to_string())
        })();
        let Some(account) = found else { continue };
        let corroborated = fs::read_dir(proc_root).ok()?.flatten().any(|entry| {
            if fs::read_link(entry.path().join("exe"))
                .ok()
                .as_deref()
                .and_then(Path::file_name)
                != Some(std::ffi::OsStr::new("steamwebhelper"))
            {
                return false;
            }
            let Some(pid) = entry.file_name().to_str().and_then(|v| v.parse().ok()) else {
                return false;
            };
            if identity(proc_root, pid).is_none() {
                return false;
            }
            if !descendant(proc_root, pid, process) {
                return false;
            }
            let Ok(bytes) = fs::read(entry.path().join("cmdline")) else {
                return false;
            };
            if bytes.len() > 64 * 1024 {
                return false;
            }
            let args = bytes.split(|b| *b == 0).collect::<Vec<_>>();
            args.contains(&format!("-steampid={}", process.pid).as_bytes())
                && args.contains(&format!("-steamid={account}").as_bytes())
        });
        if corroborated && identity(proc_root, process.pid).as_ref() == Some(process) {
            return Some(account);
        }
    }
    None
}
/// Best-effort legacy account hint. Absence is unknown, never proof of signed-out.
/// This is not launch readiness or authority for Cloud/save writes.
pub fn verified_official_account() -> Option<String> {
    let home = mygs_library::home::get().home.clone()?;
    let proc = Path::new("/proc");
    let owner = official(proc)?;
    playing_account(proc, &home, &owner)
}
pub const NOTICES: [&str; 4] = [
    "Steam started while this game uses standalone support. This attempt keeps its selected backend; close the other client after play.",
    "The Steam service required by this attempt stopped or was replaced. MyGS is closing its own game and preserving local progress.",
    "Steam changed its playing account during this attempt. MyGS has kept the original session and has not moved or uploaded progress using the replacement account.",
    "Steam reports this account is playing in another session. MyGS is closing its own game and preserving local progress; the other session is unchanged.",
];
pub fn valid_notice(text: &str) -> bool {
    NOTICES.contains(&text)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Healthy,
    Conflict,
    ServiceLost,
    AccountChanged,
    PlayingElsewhere,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Notice {
    pub app_id: String,
    pub backend: Backend,
    pub state: State,
    pub notice: Option<String>,
}
impl Notice {
    fn set(&mut self, state: State) {
        if self.state == State::ServiceLost || state == State::Healthy {
            return;
        }
        self.state = state;
        self.notice = Some(
            match state {
                State::Conflict => NOTICES[0],
                State::ServiceLost => NOTICES[1],
                State::AccountChanged => NOTICES[2],
                State::PlayingElsewhere => NOTICES[3],
                State::Healthy => return,
            }
            .into(),
        );
    }
}
#[derive(Clone)]
pub struct Watch(Arc<Mutex<Notice>>);
impl Watch {
    pub fn notice(&self) -> Notice {
        self.0.lock().unwrap().clone()
    }
    pub fn failure(&self) -> Option<String> {
        let notice = self.notice();
        matches!(notice.state, State::ServiceLost | State::PlayingElsewhere)
            .then_some(notice.notice)
            .flatten()
    }
}
#[derive(Serialize, Deserialize)]
struct Record {
    version: u8,
    attempt: String,
    owner: ProcessIdentity,
    notice: Notice,
}
fn write(path: &Path, record: &Record) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(
        path.parent()
            .context("Steam status directory unavailable")?,
    )?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(&serde_json::to_vec(record)?)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
fn read(path: &Path) -> Result<Record> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0
            && meta.len() <= 4096,
        "Invalid Steam session notice"
    );
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 4096, "Invalid Steam session notice");
    Ok(serde_json::from_slice(&bytes)?)
}
fn observed(
    backend: Backend,
    required: &ProcessIdentity,
    initial_account: Option<&str>,
    alive: Option<&ProcessIdentity>,
    _current_official: Option<&ProcessIdentity>,
    current_account: Option<&str>,
) -> State {
    if alive != Some(required) {
        State::ServiceLost
    } else if backend == Backend::Hybrid
        && initial_account.is_some()
        && current_account.is_some()
        && initial_account != current_account
    {
        State::AccountChanged
    } else {
        State::Healthy
    }
}
pub struct Monitor {
    watch: Watch,
    task: tokio::task::JoinHandle<()>,
    path: PathBuf,
    attempt: String,
    required: ProcessIdentity,
    initial_account: Option<String>,
}
impl Monitor {
    pub fn start(root: &Path, app: &str, backend: Backend, core: Option<u32>) -> Result<Self> {
        crate::valid_app(app)?;
        fs::create_dir_all(root)?;
        let proc_root = PathBuf::from("/proc");
        let home = mygs_library::home::get()
            .home
            .clone()
            .context("Steam owner home unavailable")?;
        let required = match backend {
            Backend::Standalone => identity(
                &proc_root,
                core.context("Standalone service identity unavailable")?,
            ),
            Backend::Hybrid => official(&proc_root),
        }
        .context("Steam required service stopped during preparation")?;
        let initial_account = if backend == Backend::Hybrid {
            playing_account(&proc_root, &home, &required)
        } else {
            None
        };
        let owner =
            identity(&proc_root, std::process::id()).context("Steam attempt owner unavailable")?;
        let attempt = format!(
            "{}-{}",
            owner.pid,
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        let path = root.join("active-session.json");
        let watch = Watch(Arc::new(Mutex::new(Notice {
            app_id: app.into(),
            backend,
            state: State::Healthy,
            notice: None,
        })));
        write(
            &path,
            &Record {
                version: 1,
                attempt: attempt.clone(),
                owner: owner.clone(),
                notice: watch.notice(),
            },
        )?;
        let task_watch = watch.clone();
        let task_path = path.clone();
        let task_attempt = attempt.clone();
        let retained_required = required.clone();
        let retained_account = initial_account.clone();
        let coordinator_root = root.to_owned();
        let task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let official = official(&proc_root);
                let current_account = official
                    .as_ref()
                    .and_then(|p| playing_account(&proc_root, &home, p));
                let mut state = observed(
                    backend,
                    &required,
                    initial_account.as_deref(),
                    identity(&proc_root, required.pid).as_ref(),
                    official.as_ref(),
                    current_account.as_deref(),
                );
                if backend == Backend::Standalone
                    && crate::session_coordinator::status(&coordinator_root)
                        .await
                        .is_ok_and(|status| status["playing_elsewhere"] == true)
                {
                    state = State::PlayingElsewhere;
                }
                let changed = {
                    let mut notice = task_watch.0.lock().unwrap();
                    let previous = notice.state;
                    notice.set(state);
                    (notice.state != previous).then(|| notice.clone())
                };
                if let Some(notice) = changed {
                    let _ = write(
                        &task_path,
                        &Record {
                            version: 1,
                            attempt: task_attempt.clone(),
                            owner: owner.clone(),
                            notice,
                        },
                    );
                }
            }
        });
        Ok(Self {
            watch,
            task,
            path,
            attempt,
            required: retained_required,
            initial_account: retained_account,
        })
    }
    pub fn account_id(&self) -> Option<&str> {
        self.initial_account.as_deref()
    }
    pub fn ready(&self) -> Result<()> {
        ensure!(
            identity(Path::new("/proc"), self.required.pid).as_ref() == Some(&self.required),
            "Steam stopped or was replaced during preparation. Retry after checking Steam"
        );
        let notice = self.watch.notice();
        ensure!(
            !matches!(notice.state, State::ServiceLost | State::PlayingElsewhere),
            "{}",
            notice
                .notice
                .unwrap_or_else(|| "Steam changed during preparation. Retry".into())
        );
        Ok(())
    }
    pub fn watch(&self) -> Watch {
        self.watch.clone()
    }
    pub fn notice(&self) -> Notice {
        self.watch.notice()
    }
    pub fn failure(&self) -> Option<String> {
        self.watch.failure()
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        self.task.abort();
        if read(&self.path).is_ok_and(|record| record.attempt == self.attempt) {
            let _ = fs::remove_file(&self.path);
        }
    }
}
pub fn status(root: &Path) -> Option<Notice> {
    let record = read(&root.join("active-session.json")).ok()?;
    if record.version != 1
        || identity(Path::new("/proc"), record.owner.pid).as_ref() != Some(&record.owner)
    {
        return None;
    }
    let mut notice = Notice {
        state: State::Healthy,
        notice: None,
        ..record.notice.clone()
    };
    notice.set(record.notice.state);
    Some(notice)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn pid(pid: u32, birth: &str) -> ProcessIdentity {
        ProcessIdentity {
            pid,
            birth: birth.into(),
        }
    }
    #[test]
    fn a_client_without_active_user_is_signed_in_by_its_connection_log() {
        let home = tempfile::tempdir().unwrap();
        let logs = home.path().join(".local/share/Steam/logs");
        fs::create_dir_all(&logs).unwrap();
        let log = logs.join("connection_log.txt");
        assert!(!client_logged_on(home.path(), None));
        fs::write(&log, "[2026-11-10 23:33:33] [Logged Off, 0, 0] [U:1:1] bye\n[2026-11-12 15:38:35] Verifying installation...\n[2026-11-12 15:38:40] [Connecting, 4, 0] [U:1:1] ping\n").unwrap();
        assert!(!client_logged_on(home.path(), None));
        assert_eq!(
            client_sign_in_state(home.path(), None),
            Some(ClientSignInState::Connecting)
        );
        let mut text = fs::read_to_string(&log).unwrap();
        text.push_str("[2026-11-12 15:38:41] [Logged On, 4, 7] [U:1:1] RecvMsgClientLogOnResponse() : processing complete\n[2026-11-12 15:38:41] CClientJobGetClientUpdateHosts: cached\n");
        fs::write(&log, text).unwrap();
        assert!(client_logged_on(home.path(), None));
        assert_eq!(client_sign_in_state(home.path(), None), None);
        fs::write(&log, "[2026-11-12 16:14:50] [Connecting, 4, 0] [U:1:7] ConnectFailed('Connection Failed':0)\n[2026-11-12 16:14:50] [Logged Off, 4, 0] [U:1:7] StartAutoReconnect() will start in 49.0 seconds (attempt 5)\n").unwrap();
        assert_eq!(
            client_sign_in_state(home.path(), None),
            Some(ClientSignInState::LoggedOff)
        );
        assert!(!client_logged_on(home.path(), None));
        fs::write(
            &log,
            "[2026-12-05 13:26:57] [Logged Off, 4, 0] [U:1:7] LogOn() called; not connected yet, scheduling connection. Schedule init returned 1\n",
        )
        .unwrap();
        assert_eq!(
            client_sign_in_state(home.path(), None),
            Some(ClientSignInState::Connecting)
        );
        assert!(!client_logged_on(home.path(), None));
        fs::write(
            &log,
            "[2026-11-12 16:14:50] [Logged Off, 0, 0] [U:1:0] no account\n",
        )
        .unwrap();
        assert_eq!(client_sign_in_state(home.path(), None), None);
    }
    #[test]
    fn a_started_client_is_signed_in_only_by_what_it_logs_after_the_start() {
        use std::io::Write;
        let home = tempfile::tempdir().unwrap();
        let logs = home.path().join(".local/share/Steam/logs");
        fs::create_dir_all(&logs).unwrap();
        let log = logs.join("connection_log.txt");
        // The previous client was ended while signed in, and its registry still names the user.
        fs::write(&log, "[2026-11-27 07:21:38] [Logged On, 4, 7] [U:1:7] RecvMsgClientLogOnResponse() : processing complete\n").unwrap();
        fs::write(
            home.path().join(".local/share/Steam/registry.vdf"),
            "\"Registry\"{\"HKCU\"{\"Software\"{\"Valve\"{\"Steam\"{\"ActiveProcess\"{\"ActiveUser\" \"7\"}}}}}}",
        )
        .unwrap();
        assert!(client_logged_on(home.path(), None));
        let marks = connection_log_marks(home.path());
        assert!(!client_logged_on(home.path(), Some(&marks)));
        let append = |text: &str| {
            fs::OpenOptions::new()
                .append(true)
                .open(&log)
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap()
        };
        append(
            "[2026-11-27 07:21:44] [Logged Off, 0, 0] [U:1:0] CCMInterface::SetSteamID( [U:1:0] )\n",
        );
        assert!(!client_logged_on(home.path(), Some(&marks)));
        assert_eq!(client_sign_in_state(home.path(), Some(&marks)), None);
        append(
            "[2026-11-27 07:21:45] [Logged Off, 4, 0] [U:1:7] LogOn() called; not connected yet\n",
        );
        assert_eq!(
            client_sign_in_state(home.path(), Some(&marks)),
            Some(ClientSignInState::Connecting)
        );
        assert!(!client_logged_on(home.path(), Some(&marks)));
        append(
            "[2026-11-27 07:21:46] [Logged On, 4, 7] [U:1:7] RecvMsgClientLogOnResponse() : processing complete\n",
        );
        assert!(client_logged_on(home.path(), Some(&marks)));
        // A rotated log is shorter than its mark: all of it was written by the new client.
        fs::write(&log, "[2026-11-27 07:21:46] [Logged On, 4, 7] [U:1:7] ok\n").unwrap();
        assert!(client_logged_on(home.path(), Some(&marks)));
    }
    #[test]
    fn active_attempt_never_switches_backend_on_client_changes() {
        let core = pid(10, "100");
        let official = pid(20, "200");
        assert_eq!(
            observed(
                Backend::Standalone,
                &core,
                None,
                Some(&core),
                Some(&official),
                None
            ),
            State::Healthy
        );
        assert_eq!(
            observed(
                Backend::Standalone,
                &core,
                None,
                None,
                Some(&official),
                None
            ),
            State::ServiceLost
        );
        assert_eq!(
            observed(
                Backend::Hybrid,
                &official,
                Some("A"),
                Some(&official),
                Some(&official),
                Some("B")
            ),
            State::AccountChanged
        );
        assert_eq!(
            observed(
                Backend::Hybrid,
                &official,
                Some("A"),
                Some(&official),
                Some(&official),
                None
            ),
            State::Healthy
        );
        assert_eq!(
            observed(
                Backend::Hybrid,
                &official,
                None,
                Some(&official),
                Some(&official),
                None
            ),
            State::Healthy
        );
        assert_eq!(
            observed(
                Backend::Hybrid,
                &official,
                None,
                Some(&pid(20, "new")),
                Some(&official),
                None
            ),
            State::ServiceLost
        );
    }
    #[test]
    fn notice_is_bounded_and_latched_without_exposing_accounts() {
        let mut notice = Notice {
            app_id: "620".into(),
            backend: Backend::Standalone,
            state: State::Healthy,
            notice: None,
        };
        notice.set(State::Conflict);
        notice.set(State::Healthy);
        assert_eq!(notice.state, State::Conflict);
        notice.set(State::ServiceLost);
        notice.set(State::Conflict);
        assert_eq!(notice.state, State::ServiceLost);
        let text = serde_json::to_string(&notice).unwrap();
        assert!(!text.contains("steam_id"));
        assert!(text.len() < 512);
    }
    #[test]
    fn an_executable_or_stale_orphan_is_not_a_ready_official_account() {
        let root = tempfile::tempdir().unwrap();
        let proc = root.path().join("proc");
        let home = root.path().join("home");
        fs::create_dir_all(home.join(".steam")).unwrap();
        let process = |pid: u32, name: &str, parent: u32| {
            let path = proc.join(pid.to_string());
            fs::create_dir_all(&path).unwrap();
            if fs::symlink_metadata(path.join("exe")).is_err() {
                std::os::unix::fs::symlink(format!("/usr/lib/steam/{name}"), path.join("exe"))
                    .unwrap();
            }
            let mut fields = vec!["0".to_owned(); 20];
            fields[0] = "S".into();
            fields[1] = parent.to_string();
            fields[19] = "100".into();
            fs::write(
                path.join("stat"),
                format!("{pid} ({name}) {}", fields.join(" ")),
            )
            .unwrap();
        };
        process(100, "steam", 1);
        let owner = official(&proc).unwrap();
        assert_eq!(playing_account(&proc, &home, &owner), None);
        fs::write(home.join(".steam/registry.vdf"),"\"Registry\" { \"HKCU\" { \"Software\" { \"Valve\" { \"Steam\" { \"ActiveProcess\" { \"pid\" \"100\" \"ActiveUser\" \"1\" } } } } } }").unwrap();
        process(200, "steamwebhelper", 1);
        fs::write(
            proc.join("200/cmdline"),
            b"steamwebhelper\0-steampid=100\0-steamid=76561197960265729\0",
        )
        .unwrap();
        assert_eq!(playing_account(&proc, &home, &owner), None);
        process(200, "steamwebhelper", 100);
        assert_eq!(
            playing_account(&proc, &home, &owner).as_deref(),
            Some("76561197960265729")
        );
    }
    #[tokio::test]
    async fn required_service_loss_is_observed_without_stopping_unrelated_processes() {
        let root = tempfile::tempdir().unwrap();
        let mut core = tokio::process::Command::new("/bin/sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut unrelated = tokio::process::Command::new("/bin/sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let monitor = Monitor::start(root.path(), "620", Backend::Standalone, core.id()).unwrap();
        core.kill().await.unwrap();
        core.wait().await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while monitor.failure().is_none() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(unrelated.try_wait().unwrap().is_none());
        assert_eq!(status(root.path()).unwrap().backend, Backend::Standalone);
        assert_eq!(status(root.path()).unwrap().state, State::ServiceLost);
        drop(monitor);
        assert!(status(root.path()).is_none());
        unrelated.kill().await.unwrap();
        unrelated.wait().await.unwrap();
    }
    #[test]
    fn stale_attempt_status_is_not_reported_as_live() {
        let temp = tempfile::tempdir().unwrap();
        let record = Record {
            version: 1,
            attempt: "fixture".into(),
            owner: pid(std::process::id(), "wrong birth"),
            notice: Notice {
                app_id: "620".into(),
                backend: Backend::Hybrid,
                state: State::ServiceLost,
                notice: Some("fixture".into()),
            },
        };
        write(&temp.path().join("active-session.json"), &record).unwrap();
        assert!(status(temp.path()).is_none());
    }
}
