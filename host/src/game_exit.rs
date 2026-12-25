//! How a game ended, from what its launch guard saw. The guard reaps the
//! sandbox wrapper, so the game's own exit code and signal are known only there: it writes a
//! small outcome file beside its consumed request, and the worker reads it when the
//! compositor exits. A close MyGS started is decided by the worker, never from a code.
use anyhow::Result;
use mss_transport::CloseReason;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The guard reads the adapter's declared exit messages from this environment entry.
pub const EXIT_CODES_ENV: &str = "MYGS_GAME_EXIT_CODES";
/// The guard reads the adapter's declared save paths from this environment entry.
pub const SAVES_ENV: &str = "MYGS_GAME_SAVES";

/// A game's end: the stable reason, and the adapter's message when its exit code listed one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndReason {
    pub reason: CloseReason,
    pub message: Option<String>,
}

impl EndReason {
    pub fn plain(reason: CloseReason) -> Self {
        Self {
            reason,
            message: None,
        }
    }
}

impl From<CloseReason> for EndReason {
    fn from(reason: CloseReason) -> Self {
        Self::plain(reason)
    }
}

/// The exit messages the launch guard was handed, or none when the plan declared none.
pub fn exit_codes_from_env(env: &BTreeMap<String, String>) -> BTreeMap<i32, String> {
    env.get(EXIT_CODES_ENV)
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default()
}

/// The save paths the launch guard was handed, or none when the plan declared none.
pub fn saves_from_env(env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    env.get(SAVES_ENV)
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default()
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Outcome {
    version: u32,
    end: CloseReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    code: Option<i32>,
    signal: Option<i32>,
}

/// The game's exit status read as an end. bwrap and the Steam Linux Runtime turn signal N
/// into exit 128+N; an exit that really is 128+N reads as that signal (rare, accepted).
/// Under Proton a Windows exit code arrives as its low byte and NTSTATUS crash codes collide
/// with any decoding, so only the codes a kill from outside gives through the Proton script
/// (256-N: TERM 241, KILL 247) are read as signals; every other code is an error exit.
/// Signals keep that mapping; a listed code gives its message, or a normal quit for `"ok"`.
pub fn from_status(
    code: Option<i32>,
    signal: Option<i32>,
    windows: bool,
    accepted: bool,
    exit_codes: &BTreeMap<i32, String>,
) -> EndReason {
    let decoded = signal.or(match code {
        Some(c @ (241 | 247)) if windows => Some(256 - c),
        Some(c @ 129..=159) if !windows => Some(c - 128),
        _ => None,
    });
    if decoded.is_none() && accepted {
        return EndReason::plain(CloseReason::GameQuit);
    }
    if let Some(signal) = decoded {
        let reason = match signal {
            libc::SIGSEGV
            | libc::SIGBUS
            | libc::SIGILL
            | libc::SIGFPE
            | libc::SIGABRT
            | libc::SIGTRAP
            | libc::SIGSYS => CloseReason::GameCrashed,
            libc::SIGKILL | libc::SIGTERM | libc::SIGINT | libc::SIGHUP | libc::SIGQUIT => {
                CloseReason::GameKilled
            }
            _ => CloseReason::GameExitedWithError,
        };
        return EndReason::plain(reason);
    }
    if let Some(code) = code
        && let Some(message) = exit_codes.get(&code)
    {
        return if message == "ok" {
            EndReason::plain(CloseReason::GameQuit)
        } else {
            EndReason {
                reason: CloseReason::GameExitedWithError,
                message: Some(message.clone()),
            }
        };
    }
    if code == Some(0) {
        return EndReason::plain(CloseReason::GameQuit);
    }
    if code.is_some() || signal.is_some() {
        return EndReason::plain(CloseReason::GameExitedWithError);
    }
    EndReason::plain(CloseReason::GameEnded)
}

/// Whether the game runs through Proton or wine (Steam, or umu with Proton named only in
/// its environment), whose exit codes are Windows codes.
pub fn windows_runner(
    executable: &Path,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
) -> bool {
    ["STEAM_COMPAT_DATA_PATH", "PROTONPATH", "WINEPREFIX"]
        .iter()
        .any(|key| env.contains_key(*key))
        || std::iter::once(executable)
            .chain(args.iter().map(Path::new))
            .filter_map(Path::file_name)
            .any(|name| {
                matches!(
                    name.to_str(),
                    Some("proton" | "wine" | "wine64" | "umu-run")
                )
            })
}

/// The app a Steam core launch must see reach Steam: only under Proton, whose
/// `steam.exe` stub connects early. A native Linux game may never register, so it is not checked.
pub fn steam_registration_app(game: &mss_session::Game) -> Option<u32> {
    windows_runner(&game.executable, &game.args, &game.env)
        .then(|| game.env.get("SteamAppId")?.parse().ok())
        .flatten()
}

/// The end the worker's tick saw. `observed` is the tick: Ok(true) the compositor ended,
/// Ok(false) still running, Err(store_failed) a failure. What the guard recorded wins over a
/// failure, because a Direct view (and any compositor that passes on its child's status)
/// exits non-zero when the game did. Nothing recorded on a plain end is the neutral Game ended.
pub fn tick_end(
    observed: Result<bool, bool>,
    recorded: Option<EndReason>,
    grace_over: bool,
) -> Option<EndReason> {
    match observed {
        Ok(true) => Some(recorded.unwrap_or_else(|| EndReason::plain(CloseReason::GameEnded))),
        Ok(false) => grace_over.then(|| EndReason::plain(CloseReason::GraceExpired)),
        Err(store) => Some(recorded.unwrap_or_else(|| {
            EndReason::plain(if store {
                CloseReason::StoreFailed
            } else {
                CloseReason::StreamFailed
            })
        })),
    }
}

/// Where the guard of `request` leaves its outcome: the same private directory.
pub fn outcome_path(request: &Path) -> PathBuf {
    let mut path = request.as_os_str().to_os_string();
    path.push(".outcome");
    path.into()
}

/// Written once by the guard, private and never through a link.
pub fn write(
    request: &Path,
    end: CloseReason,
    code: Option<i32>,
    signal: Option<i32>,
) -> Result<()> {
    write_end(request, &EndReason::plain(end), code, signal)
}

/// Writes the end reason and any declared exit message once, privately, never through a link.
pub fn write_end(
    request: &Path,
    end: &EndReason,
    code: Option<i32>,
    signal: Option<i32>,
) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let bytes = serde_json::to_vec(&Outcome {
        version: 1,
        end: end.reason,
        message: end.message.clone(),
        code,
        signal,
    })?;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(outcome_path(request))?
        .write_all(&bytes)?;
    Ok(())
}

/// The end the guard recorded, consumed. Missing or unreadable is unknown: Game ended.
pub fn take(path: &Path) -> CloseReason {
    take_end(path).reason
}

/// The end reason and any declared exit message the guard recorded, consumed. Missing or
/// unreadable is unknown: Game ended.
pub fn take_end(path: &Path) -> EndReason {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let mut bytes = Vec::new();
    let read = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .and_then(|file| file.take(4096).read_to_end(&mut bytes));
    let _ = std::fs::remove_file(path);
    let outcome = read
        .ok()
        .and_then(|_| serde_json::from_slice::<Outcome>(&bytes).ok())
        .filter(|outcome| outcome.version == 1);
    let end = outcome.as_ref().map_or_else(
        || EndReason::plain(CloseReason::GameEnded),
        |o| EndReason {
            reason: o.end,
            message: o.message.clone(),
        },
    );
    let message = end
        .message
        .as_ref()
        .map(|message| format!(" message={message:?}"))
        .unwrap_or_default();
    mygs_library::log::line(
        "host",
        &format!(
            "game end: reason={} exit_code={:?} signal={:?}{message}",
            id(end.reason),
            outcome.as_ref().and_then(|o| o.code),
            outcome.as_ref().and_then(|o| o.signal)
        ),
    );
    end
}

/// The kebab id of a reason, as the wire and the play record carry it.
pub fn id(reason: CloseReason) -> String {
    serde_json::to_value(reason)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    fn plain(code: Option<i32>, signal: Option<i32>, windows: bool, accepted: bool) -> CloseReason {
        from_status(code, signal, windows, accepted, &BTreeMap::new()).reason
    }

    /// The end of a real process run under bwrap when it is installed, else directly.
    fn end_of(script: &str) -> CloseReason {
        let bwrap = std::path::Path::new("/usr/bin/bwrap").exists();
        let mut command = if bwrap {
            let mut c = std::process::Command::new("/usr/bin/bwrap");
            c.args([
                "--die-with-parent",
                "--bind",
                "/",
                "/",
                "--dev-bind",
                "/dev",
                "/dev",
            ]);
            c.args(["--proc", "/proc", "--", "/bin/sh", "-c", script]);
            c
        } else {
            let mut c = std::process::Command::new("/bin/sh");
            c.args(["-c", script]);
            c
        };
        let status = command.status().unwrap();
        plain(status.code(), status.signal(), false, false)
    }

    #[test]
    fn real_processes_end_as_quit_error_crash_or_killed() {
        assert_eq!(end_of("exit 0"), CloseReason::GameQuit);
        assert_eq!(end_of("exit 3"), CloseReason::GameExitedWithError);
        assert_eq!(
            end_of("ulimit -c 0; kill -SEGV $$"),
            CloseReason::GameCrashed
        );
        assert_eq!(
            end_of("ulimit -c 0; kill -ABRT $$"),
            CloseReason::GameCrashed
        );
        // Killed from outside: a child the shell waits for is KILLed by its parent.
        assert_eq!(
            end_of("sleep 30 & kill -KILL $!; wait $!"),
            CloseReason::GameKilled
        );
        assert_eq!(end_of("kill -TERM $$"), CloseReason::GameKilled);
    }

    #[test]
    fn wrapper_and_proton_codes_decode_to_signals() {
        // bwrap and the Steam Linux Runtime: 128+N.
        assert_eq!(
            plain(Some(139), None, false, false),
            CloseReason::GameCrashed
        );
        assert_eq!(
            plain(Some(137), None, false, false),
            CloseReason::GameKilled
        );
        assert_eq!(
            plain(Some(143), None, false, false),
            CloseReason::GameKilled
        );
        // Proton: only a kill from outside (256-N) is a signal; a Windows code is not.
        assert_eq!(plain(Some(241), None, true, false), CloseReason::GameKilled);
        assert_eq!(
            plain(Some(245), None, true, false),
            CloseReason::GameExitedWithError
        );
        // 0xC00000FD (stack overflow) arrives as 253, never SIGQUIT.
        assert_eq!(
            plain(Some(253), None, true, false),
            CloseReason::GameExitedWithError
        );
        // 0xC0000089 arrives as 137: no 128+N decoding under Proton.
        assert_eq!(
            plain(Some(137), None, true, false),
            CloseReason::GameExitedWithError
        );
        assert_eq!(plain(Some(247), None, true, false), CloseReason::GameKilled);
        assert_eq!(
            plain(Some(247), None, false, false),
            CloseReason::GameExitedWithError
        );
        // A raw signal from a process reaped directly.
        assert_eq!(
            plain(None, Some(libc::SIGSEGV), false, false),
            CloseReason::GameCrashed
        );
        // An installer code the runner accepts is a normal quit; nothing known is neutral.
        assert_eq!(plain(Some(1), None, true, true), CloseReason::GameQuit);
        assert_eq!(plain(None, None, false, false), CloseReason::GameEnded);
    }

    #[test]
    fn proton_and_wine_are_found_in_the_command() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let none = std::collections::BTreeMap::new();
        assert!(windows_runner(
            Path::new("/p/proton"),
            &args(&["waitforexitandrun", "g.exe"]),
            &none
        ));
        assert!(windows_runner(
            Path::new("/s/_v2-entry-point"),
            &args(&[
                "--verb=waitforexitandrun",
                "--",
                "/p/proton",
                "run",
                "g.exe"
            ]),
            &none
        ));
        // umu names Proton only in its environment.
        let umu = [("PROTONPATH".to_owned(), "/t/GE-Proton".to_owned())].into();
        assert!(windows_runner(Path::new("/r/umu"), &args(&["g.exe"]), &umu));
        assert!(!windows_runner(
            Path::new("/g/TrickyTowers.x86"),
            &[],
            &none
        ));
    }

    #[test]
    fn only_a_proton_launch_waits_for_steam() {
        let game = |executable: &str, env: &[(&str, &str)]| mss_session::Game {
            process_visibility: Default::default(),
            id: "g".into(),
            name: "G".into(),
            executable: executable.into(),
            args: Vec::new(),
            cwd: None,
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        // Native Linux core launches also carry SteamAppId: they never wait.
        assert_eq!(
            steam_registration_app(&game("/g/game.x86_64", &[("SteamAppId", "620")])),
            None
        );
        assert_eq!(
            steam_registration_app(&game(
                "/p/proton",
                &[("SteamAppId", "620"), ("STEAM_COMPAT_DATA_PATH", "/c")]
            )),
            Some(620)
        );
        assert_eq!(steam_registration_app(&game("/p/proton", &[])), None);
    }

    #[test]
    fn a_recorded_game_end_beats_a_failure_and_grace_counts_only_while_running() {
        use CloseReason::*;
        let plain = |reason| Some(EndReason::plain(reason));
        assert_eq!(tick_end(Ok(false), None, false), None);
        assert_eq!(tick_end(Ok(false), None, true), plain(GraceExpired));
        assert_eq!(tick_end(Ok(true), None, true), plain(GameEnded));
        assert_eq!(tick_end(Ok(true), plain(GameQuit), false), plain(GameQuit));
        // A Direct view exits non-zero when the game crashed: the guard's word wins.
        assert_eq!(
            tick_end(Err(false), plain(GameCrashed), false),
            plain(GameCrashed)
        );
        assert_eq!(tick_end(Err(false), None, false), plain(StreamFailed));
        assert_eq!(tick_end(Err(true), None, false), plain(StoreFailed));
    }

    #[test]
    fn tick_end_keeps_the_declared_message() {
        use CloseReason::*;
        let end = EndReason {
            reason: GameExitedWithError,
            message: Some("The build is missing. Run setup again.".into()),
        };
        assert_eq!(tick_end(Ok(true), Some(end.clone()), false), Some(end));
        assert_eq!(
            tick_end(Err(false), None, false),
            Some(EndReason::plain(StreamFailed))
        );
        assert_eq!(
            tick_end(Ok(false), None, true),
            Some(EndReason::plain(GraceExpired))
        );
    }

    #[test]
    fn a_listed_exit_code_gives_its_message() {
        let codes = std::collections::BTreeMap::from([(
            120,
            "The build is missing. Run setup again.".to_string(),
        )]);
        let end = from_status(Some(120), None, false, false, &codes);
        assert_eq!(end.reason, CloseReason::GameExitedWithError);
        assert_eq!(
            end.message.as_deref(),
            Some("The build is missing. Run setup again.")
        );
    }

    #[test]
    fn ok_code_is_a_normal_end() {
        let codes = std::collections::BTreeMap::from([(120, "ok".to_string())]);
        let end = from_status(Some(120), None, false, false, &codes);
        assert_eq!(end.reason, CloseReason::GameQuit);
        assert_eq!(end.message, None);
    }

    #[test]
    fn signals_keep_their_mapping() {
        let codes = std::collections::BTreeMap::from([
            (139, "custom crash".to_string()),
            (143, "custom kill".to_string()),
            (241, "custom proton kill".to_string()),
        ]);
        let crash = from_status(Some(139), None, false, false, &codes);
        assert_eq!(crash.reason, CloseReason::GameCrashed);
        assert_eq!(crash.message, None);
        let killed = from_status(Some(143), None, false, false, &codes);
        assert_eq!(killed.reason, CloseReason::GameKilled);
        assert_eq!(killed.message, None);
        let proton = from_status(Some(241), None, true, false, &codes);
        assert_eq!(proton.reason, CloseReason::GameKilled);
        assert_eq!(proton.message, None);
        let raw = from_status(None, Some(libc::SIGSEGV), false, false, &codes);
        assert_eq!(raw.reason, CloseReason::GameCrashed);
        assert_eq!(raw.message, None);
    }

    #[test]
    fn the_outcome_carries_the_exit_message_to_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let request = dir.path().join("launch-request-y.json");
        let end = EndReason {
            reason: CloseReason::GameExitedWithError,
            message: Some("The build is missing.".into()),
        };
        write_end(&request, &end, Some(120), None).unwrap();
        assert_eq!(take_end(&outcome_path(&request)), end);
    }

    #[test]
    fn the_outcome_is_private_read_once_and_unknown_when_missing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let request = dir.path().join("launch-request-x.json");
        write(&request, CloseReason::GameCrashed, Some(139), None).unwrap();
        let path = outcome_path(&request);
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Written once: a second outcome for the same request is refused.
        assert!(write(&request, CloseReason::GameQuit, Some(0), None).is_err());
        assert_eq!(take(&path), CloseReason::GameCrashed);
        assert!(!path.exists());
        assert_eq!(take(&path), CloseReason::GameEnded);
    }
}
