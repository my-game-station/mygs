//! Play here for a game played on this host's own screen: the decisions of
//! the take-over, apart from the worker that carries them out (`bin/myhost/local_remote.rs`).
//! Nothing here runs until a device confirms Play here.
use anyhow::{Context, Result, bail, ensure};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The daemon route the worker asks before it captures the game and when it gives it back.
pub const ROUTE: &str = "/mygs/internal/local-remote";

/// `op` is `take` (answers the local launcher's `pid`), `release` or `stop`.
pub async fn ask_daemon(
    socket: &Path,
    client: &crate::feature::TrustedClient,
    op: &str,
    game: &str,
    instance: &str,
) -> Result<serde_json::Value> {
    let body = serde_json::json!({"op": op, "game": game, "instance": instance});
    crate::launch_resolver::internal(socket, client, ROUTE, body).await
}

/// The first picture must reach the device this long after its stream started, or the game
/// goes back to the host's window (the same bound as a staged Play here).
pub const PICTURE_LIMIT: Duration = Duration::from_secs(3);
/// The device must start its stream this long after its Launch was answered.
pub const STREAM_LIMIT: Duration = Duration::from_secs(10);
/// Streamscope's own node wait is 2 s; this leaves room for the property round trip.
pub const CONNECT_LIMIT: Duration = Duration::from_secs(3);
/// After the first picture, a device that leaves gives the game back to the window this long
/// after: its own Close game (sent after its stream ends) still closes the game.
pub const LEAVE_HOLD: Duration = Duration::from_secs(2);
/// Streams the game opens later are moved to the device's sink at most this often, and this
/// often when the sound server's events are not available.
pub const AUDIO_REMATCH: Duration = Duration::from_millis(500);
/// With the sound server's events, the streams are still listed this often, for a stream
/// whose process joined the game's tree after it was first seen.
pub const AUDIO_SLOW: Duration = Duration::from_secs(5);

/// What the game's compositor gave the game: its displays and input socket.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompositorEnvironment {
    pub display: String,
    pub wayland: Option<String>,
    pub eis: PathBuf,
    pub xauthority: Option<String>,
}

/// `/proc/<pid>/environ`: the keys a take-over needs. `DISPLAY` and an absolute
/// `LIBEI_SOCKET` are required.
pub fn parse_environ(bytes: &[u8]) -> Result<CompositorEnvironment> {
    let mut found = CompositorEnvironment::default();
    let mut eis = None;
    for entry in bytes.split(|b| *b == 0) {
        let Ok(entry) = std::str::from_utf8(entry) else {
            continue;
        };
        let Some((key, value)) = entry.split_once('=') else {
            continue;
        };
        match key {
            "DISPLAY" => found.display = value.into(),
            "WAYLAND_DISPLAY" => found.wayland = Some(value.into()),
            "LIBEI_SOCKET" => eis = Some(PathBuf::from(value)),
            "XAUTHORITY" => found.xauthority = Some(value.into()),
            _ => {}
        }
    }
    ensure!(
        found.display.starts_with(':'),
        "the game has no compositor display"
    );
    // Streamscope sets a bare name relative to the runtime directory.
    found.eis = eis.context("the game has no compositor input socket")?;
    Ok(found)
}

fn exe_name(proc: &Path, pid: u32) -> Option<String> {
    let exe = std::fs::read_link(proc.join(pid.to_string()).join("exe")).ok()?;
    Some(exe.file_name()?.to_str()?.to_owned())
}

/// The one compositor below the local launcher `launcher`.
pub fn find_compositor(proc: &Path, launcher: u32) -> Result<u32> {
    let found: Vec<u32> = crate::game_program::descendants(proc, launcher)
        .into_iter()
        .filter(|pid| *pid != launcher)
        .filter(|pid| {
            exe_name(proc, *pid)
                .is_some_and(|name| crate::launch_resolver::COMPOSITORS.contains(&name.as_str()))
        })
        .collect();
    match found.as_slice() {
        [pid] => Ok(*pid),
        [] => bail!("the local game has no compositor"),
        _ => bail!("the local game has more than one compositor"),
    }
}

/// The compositor's environment as its game sees it: from its first direct child that has one.
pub fn compositor_environment(proc: &Path, compositor: u32) -> Result<CompositorEnvironment> {
    let mut children: Vec<u32> = crate::game_program::descendants(proc, compositor)
        .into_iter()
        .filter(|pid| *pid != compositor && parent(proc, *pid) == Some(compositor))
        .collect();
    children.sort_unstable();
    let mut last = None;
    for child in children {
        match std::fs::read(proc.join(child.to_string()).join("environ"))
            .map_err(anyhow::Error::from)
            .and_then(|bytes| parse_environ(&bytes))
        {
            Ok(environment) => return Ok(environment),
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("the compositor runs no game")))
}

/// The refresh the local launch gave its compositor (`-r <fps>`, the last one wins as in
/// gamescope's own parser).
pub fn compositor_refresh(proc: &Path, compositor: u32) -> Option<u32> {
    compositor_number(proc, compositor, b"-r")
}

/// The game's screen on the host (`-w`, `-h`, as the local launch gave them): a take-over
/// keeps it, so the game never picks another size for the device's shape. Slime Rancher 2
/// drew 3057x2160 on a 2412x1080 game screen and kept a wrong size back in the window.
pub fn compositor_game_screen(proc: &Path, compositor: u32) -> Option<(u32, u32)> {
    let width = compositor_number(proc, compositor, b"-w")?;
    let height = compositor_number(proc, compositor, b"-h")?;
    Some((width, height))
}

/// A compositor option's positive number, the last one before the game's own arguments
/// (`--`) winning as in gamescope's own parser.
fn compositor_number(proc: &Path, compositor: u32, flag: &[u8]) -> Option<u32> {
    let cmdline = std::fs::read(proc.join(compositor.to_string()).join("cmdline")).ok()?;
    let args: Vec<&[u8]> = cmdline.split(|b| *b == 0).collect();
    let own = args
        .iter()
        .position(|arg| *arg == b"--")
        .unwrap_or(args.len());
    args[..own]
        .windows(2)
        .rev()
        .find(|pair| pair[0] == flag)
        .and_then(|pair| std::str::from_utf8(pair[1]).ok()?.parse().ok())
        .filter(|value| *value > 0)
}

/// The take-over stream never runs faster than the game draws on the host: a 120 Hz phone
/// asked 120 fps of a game the host showed at 60, and every frame was a capture gap.
pub fn take_over_fps(asked: u32, local_refresh: Option<u32>) -> u32 {
    local_refresh.map_or(asked, |refresh| asked.min(refresh))
}

fn parent(proc: &Path, pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(proc.join(pid.to_string()).join("stat")).ok()?;
    crate::game_program::parent_of(&stat)
}

/// An `LIBEI_SOCKET` name is relative to the runtime directory.
pub fn eis_path(eis: &Path, runtime: &Path) -> PathBuf {
    if eis.is_absolute() {
        eis.to_owned()
    } else {
        runtime.join(eis)
    }
}

/// The `MYGS_REMOTE` property value (Streamscope `mygs_remote.hpp`).
pub fn remote_value(
    seq: u32,
    pipewire: &str,
    events: &Path,
    mode: (u32, u32, u32),
    game: Option<(u32, u32)>,
) -> Result<String> {
    let events = events.to_str().context("events socket path is not UTF-8")?;
    for path in [pipewire, events] {
        ensure!(
            path.starts_with('/') && path.len() <= 107 && !path.contains(char::is_whitespace),
            "remote socket path is not usable"
        );
    }
    let (width, height, hz) = mode;
    let size = |w: u32, h: u32| (2..=8192).contains(&w) && (2..=8192).contains(&h);
    ensure!(
        size(width, height) && (1..=240).contains(&hz),
        "remote mode out of range"
    );
    let mut value =
        format!("seq={seq} pipewire={pipewire} events={events} mode={width}x{height}@{hz}");
    if let Some((w, h)) = game {
        ensure!(size(w, h), "remote game size out of range");
        value.push_str(&format!(" game={w}x{h}"));
    }
    Ok(value)
}

/// One line on the events socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteEvent {
    Render {
        seq: u32,
        size: (u32, u32),
    },
    Connected {
        seq: u32,
        node: u32,
    },
    Refused {
        seq: u32,
        reason: String,
    },
    /// The remote ended on Streamscope's side: the window is back.
    Ended {
        seq: u32,
    },
    Other,
}

pub fn parse_event(line: &str) -> RemoteEvent {
    let mut words = line.split_whitespace();
    let kind = words.next();
    if !matches!(kind, Some("remote" | "render")) {
        return RemoteEvent::Other;
    }
    let mut seq = None;
    let mut result = None;
    let mut node = None;
    let mut size = (0u32, 0u32);
    for word in words {
        match word.split_once('=') {
            Some(("seq", v)) => seq = v.parse().ok(),
            Some(("result", v)) => result = Some(v),
            Some(("width", v)) => size.0 = v.parse().unwrap_or_default(),
            Some(("height", v)) => size.1 = v.parse().unwrap_or_default(),
            Some(("node", v)) => node = v.parse().ok(),
            _ => {}
        }
    }
    let Some(seq) = seq else {
        return RemoteEvent::Other;
    };
    if kind == Some("render") {
        return if size.0 >= 320 && size.1 >= 180 {
            RemoteEvent::Render { seq, size }
        } else {
            RemoteEvent::Other
        };
    }
    match (result, node) {
        (Some("connected"), Some(node)) if node != 0 => RemoteEvent::Connected { seq, node },
        (Some(r), _) if r.starts_with("refused") => RemoteEvent::Refused {
            seq,
            reason: r.strip_prefix("refused:").unwrap_or("").into(),
        },
        (Some("cleared" | "lost" | "replaced"), _) => RemoteEvent::Ended { seq },
        _ => RemoteEvent::Other,
    }
}

/// Where a take-over stands until the device has its first picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Commit {
    Wait,
    Commit,
    /// Back to the host's window: no stream, or no picture in time.
    Rollback,
}

/// `since`: time since the Launch was answered; `picture`: the attached stream's first
/// picture status (sent, waited), none before the device streams.
pub fn commit(since: Duration, picture: Option<(bool, Duration)>) -> Commit {
    match picture {
        Some((true, _)) => Commit::Commit,
        Some((false, waited)) if waited >= PICTURE_LIMIT => Commit::Rollback,
        Some(_) => Commit::Wait,
        None if since >= STREAM_LIMIT => Commit::Rollback,
        None => Commit::Wait,
    }
}

/// The streams to move to the device's sink: those of the game's process tree not moved yet,
/// each with the sink it plays to now.
pub fn streams_to_move(
    inputs: &[mss_media::SinkInput],
    tree: &HashSet<u32>,
    moved: &HashMap<u32, u32>,
) -> Vec<(u32, u32)> {
    inputs
        .iter()
        .filter(|input| input.pid.is_some_and(|pid| tree.contains(&pid)))
        .filter(|input| !moved.contains_key(&input.index))
        .map(|input| (input.index, input.sink))
        .collect()
}

/// Move the streams of the compositor's process tree not moved yet to `sink`, recording each
/// with the sink it came from in `moved`. `move_one` is `mss_media::move_user_sink_input`,
/// which runs `pactl`: call it off any thread input waits for. A stream the server refuses
/// does not hold back the others; any other failure (pactl timed out) ends the pass.
pub fn move_game_streams(
    inputs: &[mss_media::SinkInput],
    proc: &Path,
    compositor: u32,
    sink: &str,
    moved: &mut HashMap<u32, u32>,
    mut move_one: impl FnMut(u32, &str) -> Result<()>,
) -> Result<()> {
    let tree: HashSet<u32> = crate::game_program::descendants(proc, compositor)
        .into_iter()
        .collect();
    // Streams that ended are forgotten, so a reused index is matched again.
    moved.retain(|index, _| inputs.iter().any(|input| input.index == *index));
    let mut refused = None;
    for (index, from) in streams_to_move(inputs, &tree, moved) {
        match move_one(index, sink) {
            Ok(()) => {
                moved.insert(index, from);
            }
            Err(error) if error.is::<mss_media::MoveRefused>() => {
                refused.get_or_insert(error);
            }
            Err(error) => return Err(error),
        }
    }
    refused.map_or(Ok(()), Err)
}

/// Each moved stream back to the sink it came from, or to the default device when that sink
/// is gone. A stream that ended since has nothing to move. Runs `pactl`.
pub fn restore_game_streams(moved: &HashMap<u32, u32>) {
    for (index, from) in moved {
        if mss_media::move_user_sink_input(*index, &from.to_string()).is_err() {
            let _ = mss_media::move_user_sink_input(*index, "@DEFAULT_SINK@");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mss_media::SinkInput;

    #[test]
    fn the_take_over_runs_at_the_local_games_refresh() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("42");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("cmdline"),
            [
                "/opt/streamscope",
                "--expose-wayland",
                "-W",
                "2560",
                "-H",
                "1440",
                "-w",
                "3840",
                "-h",
                "2160",
                "-r",
                "60",
                "-f",
                "--",
                "game",
                "-r",
                "30",
                "-w",
                "640",
                "",
            ]
            .join("\0"),
        )
        .unwrap();
        // The game's screen on the host; the game's own arguments are not the compositor's.
        assert_eq!(compositor_game_screen(root.path(), 42), Some((3840, 2160)));
        let refresh = compositor_refresh(root.path(), 42);
        assert_eq!(refresh, Some(60));
        assert_eq!(take_over_fps(120, refresh), 60);
        assert_eq!(take_over_fps(30, refresh), 30);
        // Unknown refresh: the device's request stands.
        assert_eq!(compositor_refresh(root.path(), 7), None);
        assert_eq!(take_over_fps(120, None), 120);
        std::fs::write(dir.join("cmdline"), b"gamescope\0-r\0x\0-w\x001920\0").unwrap();
        assert_eq!(compositor_refresh(root.path(), 42), None);
        assert_eq!(compositor_game_screen(root.path(), 42), None);
    }

    #[test]
    fn the_environ_gives_the_displays_and_input_socket() {
        let bytes = b"HOME=/h\0DISPLAY=:3\0WAYLAND_DISPLAY=gamescope-0\0LIBEI_SOCKET=gamescope-0-ei\0XAUTHORITY=/x\0";
        assert_eq!(
            parse_environ(bytes).unwrap(),
            CompositorEnvironment {
                display: ":3".into(),
                wayland: Some("gamescope-0".into()),
                eis: "gamescope-0-ei".into(),
                xauthority: Some("/x".into()),
            }
        );
        assert!(parse_environ(b"DISPLAY=:3\0").is_err(), "no input socket");
        assert!(parse_environ(b"LIBEI_SOCKET=/s\0").is_err(), "no display");
        assert!(parse_environ(b"DISPLAY=host:3\0LIBEI_SOCKET=/s\0").is_err());
        assert_eq!(
            eis_path(Path::new("gamescope-0-ei"), Path::new("/run/user/1")),
            Path::new("/run/user/1/gamescope-0-ei")
        );
    }

    fn process(proc: &Path, pid: u32, ppid: u32, exe: &str, environ: Option<&[u8]>) {
        let dir = proc.join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("stat"), format!("{pid} (x y) S {ppid} 1 1")).unwrap();
        std::os::unix::fs::symlink(exe, dir.join("exe")).unwrap();
        if let Some(environ) = environ {
            std::fs::write(dir.join("environ"), environ).unwrap();
        }
    }

    #[test]
    fn the_compositor_is_the_one_below_the_launcher_and_its_game_names_its_displays() {
        let root = tempfile::tempdir().unwrap();
        let proc = root.path();
        process(proc, 10, 1, "/opt/myhost", None);
        process(proc, 11, 10, "/opt/myhost", None);
        process(
            proc,
            12,
            11,
            "/opt/runtime/streamscope",
            Some(b"DISPLAY=:0\0"),
        );
        process(proc, 13, 12, "/usr/bin/bash", Some(b"DISPLAY=:9\0"));
        process(
            proc,
            14,
            12,
            "/game/game.exe",
            Some(b"DISPLAY=:2\0LIBEI_SOCKET=gamescope-0-ei\0"),
        );
        process(
            proc,
            15,
            14,
            "/game/helper",
            Some(b"DISPLAY=:7\0LIBEI_SOCKET=x\0"),
        );
        process(proc, 20, 1, "/opt/runtime/streamscope", None);
        assert_eq!(find_compositor(proc, 10).unwrap(), 12);
        let environment = compositor_environment(proc, 12).unwrap();
        assert_eq!(environment.display, ":2", "a direct child that has both");
        assert!(find_compositor(proc, 13).is_err(), "none below");
        process(proc, 16, 11, "/opt/runtime/gamescope", None);
        assert!(find_compositor(proc, 10).is_err(), "two compositors");
    }

    #[test]
    fn the_remote_value_is_checked_before_it_is_set() {
        let events = Path::new("/run/user/1/mygs-remote-1.sock");
        assert_eq!(
            remote_value(1, "/run/p/pw", events, (2400, 1080, 120), None).unwrap(),
            "seq=1 pipewire=/run/p/pw events=/run/user/1/mygs-remote-1.sock mode=2400x1080@120"
        );
        assert!(
            remote_value(2, "/p", events, (1920, 1080, 60), Some((3840, 2160)))
                .unwrap()
                .ends_with(" game=3840x2160")
        );
        assert!(remote_value(1, "relative", events, (1920, 1080, 60), None).is_err());
        assert!(remote_value(1, "/a b", events, (1920, 1080, 60), None).is_err());
        let long = format!("/{}", "a".repeat(107));
        assert!(remote_value(1, &long, events, (1920, 1080, 60), None).is_err());
        assert!(remote_value(1, "/p", events, (1, 1080, 60), None).is_err());
        assert!(remote_value(1, "/p", events, (1920, 1080, 241), None).is_err());
    }

    #[test]
    fn render_requires_a_sequence_and_size() {
        assert_eq!(
            parse_event("render seq=4 width=1920 height=1080"),
            RemoteEvent::Render {
                seq: 4,
                size: (1920, 1080)
            }
        );
        for line in [
            "render width=1920 height=1080",
            "render seq=4 height=1080",
            "render seq=4 width=1920 height=bad",
            "other seq=4 width=1920 height=1080",
        ] {
            assert_eq!(parse_event(line), RemoteEvent::Other);
        }
    }

    #[test]
    fn events_are_read_by_their_result() {
        assert_eq!(
            parse_event("remote seq=3 result=connected node=57 width=2400 height=1080 refresh=120"),
            RemoteEvent::Connected { seq: 3, node: 57 }
        );
        assert_eq!(
            parse_event("remote seq=3 result=refused:pipewire"),
            RemoteEvent::Refused {
                seq: 3,
                reason: "pipewire".into()
            }
        );
        for ended in ["cleared", "lost", "replaced"] {
            assert_eq!(
                parse_event(&format!("remote seq=4 result={ended}")),
                RemoteEvent::Ended { seq: 4 }
            );
        }
        assert_eq!(
            parse_event("remote seq=3 result=connected node=0"),
            RemoteEvent::Other
        );
        assert_eq!(
            parse_event("output-mode seq=2 result=applied"),
            RemoteEvent::Other
        );
        assert_eq!(parse_event("remote result=lost"), RemoteEvent::Other);
    }

    #[test]
    fn the_take_over_commits_at_the_first_picture_and_rolls_back_without_one() {
        let s = Duration::from_secs;
        assert_eq!(commit(s(0), None), Commit::Wait);
        assert_eq!(commit(STREAM_LIMIT, None), Commit::Rollback);
        assert_eq!(commit(s(1), Some((false, s(1)))), Commit::Wait);
        assert_eq!(commit(s(5), Some((false, PICTURE_LIMIT))), Commit::Rollback);
        assert_eq!(commit(s(60), Some((true, s(60)))), Commit::Commit);
    }

    #[test]
    fn only_the_games_own_streams_move_and_each_once() {
        let input = |index, pid| SinkInput {
            index,
            sink: 1,
            pid,
        };
        let inputs = [
            input(1, Some(12)),
            input(2, Some(99)),
            input(3, None),
            input(4, Some(14)),
        ];
        let tree = HashSet::from([12, 14]);
        assert_eq!(
            streams_to_move(&inputs, &tree, &HashMap::new()),
            [(1, 1), (4, 1)],
            "each with the sink it plays to, to go back to"
        );
        assert_eq!(
            streams_to_move(&inputs, &tree, &HashMap::from([(1, 1)])),
            [(4, 1)]
        );
    }

    #[test]
    fn a_stream_that_refuses_the_move_does_not_hold_back_the_others() {
        let root = tempfile::tempdir().unwrap();
        let input = |index| SinkInput {
            index,
            sink: 1,
            pid: Some(7),
        };
        let inputs = [input(1), input(2), input(3)];
        let mut moved = HashMap::new();
        let mut tried = Vec::new();
        let error = move_game_streams(&inputs, root.path(), 7, "remote", &mut moved, |i, _| {
            tried.push(i);
            if i == 1 {
                Err(mss_media::MoveRefused("no".into()).into())
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert!(error.is::<mss_media::MoveRefused>());
        assert_eq!(tried, [1, 2, 3]);
        assert_eq!(moved, HashMap::from([(2, 1), (3, 1)]));
        // A pactl that does not answer ends the pass: the next ones would wait as long.
        let (mut moved, mut tried) = (HashMap::new(), Vec::new());
        move_game_streams(&inputs, root.path(), 7, "remote", &mut moved, |i, _| {
            tried.push(i);
            anyhow::bail!("timed out")
        })
        .unwrap_err();
        assert_eq!(tried, [1]);
    }
}
