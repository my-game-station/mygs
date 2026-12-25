//! Whether the game's window appeared (P2 design choice 9). A game inside `gamescope-mygs`
//! sees gamescope's nested Xwayland as `DISPLAY`; gamescope lists its focusable windows on
//! that root as `(window, app id, pid)` triples in `GAMESCOPE_FOCUSABLE_WINDOWS`. The window
//! counts when one of those pids runs below the guard: Wine puts every program it starts in
//! a process group of its own, so the group of the launched command misses a Proton game.
//! That list names X windows only. A game that draws through Wine's Wayland driver is never in
//! it, so the guard takes Streamscope's own `mapped` event first (`Watch::shown`).
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Without a window signal the strip shows Playing this long after spawn.
pub const PLAYING_WITHOUT_SIGNAL: Duration = Duration::from_secs(10);
/// ponytail: a signalled game that never maps a window still reaches Playing after this
/// cap, so the strip cannot hang on a launcher that draws nothing; evidence stays unwritten.
pub const PLAYING_AT_THE_LATEST: Duration = Duration::from_secs(60);
const POLL_EVERY: Duration = Duration::from_millis(500);
/// Past Playing's cap and the Steam start check (a shown window counts as started there),
/// a window that has not shown is looked for less often.
const POLL_FAST_FOR: Duration =
    Duration::from_secs(mygs_store_steam::standalone::START_LIMIT.as_secs() + 10);
const POLL_SLOW: Duration = Duration::from_secs(5);
const PROPERTY: &str = "GAMESCOPE_FOCUSABLE_WINDOWS";

/// Playing is due once the window appeared, or after the fallback delays.
pub fn playing_due(window: Option<bool>, since_spawn: Duration) -> bool {
    window == Some(true)
        || (window.is_none() && since_spawn >= PLAYING_WITHOUT_SIGNAL)
        || since_spawn >= PLAYING_AT_THE_LATEST
}

pub struct Watch {
    xprop: Option<PathBuf>,
    /// `None` until a display reports the property; then whether the window appeared.
    window: Option<bool>,
    created: std::time::Instant,
    last: Option<std::time::Instant>,
}

/// `xprop` from `PATH`; none means no window signal.
pub fn xprop_on_path() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|directory| directory.join("xprop"))
        .find(|path| path.is_file())
}

impl Watch {
    /// `xprop` from `PATH`; no `xprop` means no window signal.
    pub fn from_path() -> Self {
        Self::new(xprop_on_path())
    }
    pub fn new(xprop: Option<PathBuf>) -> Self {
        Self {
            xprop,
            window: None,
            created: std::time::Instant::now(),
            last: None,
        }
    }
    pub fn window(&self) -> Option<bool> {
        self.window
    }
    /// The compositor said that a window of the game is there.
    pub fn shown(&mut self) {
        self.window = Some(true);
    }
    /// Whether a process at or below `root` shows a window. Polls at most every `poll_every`;
    /// once the window appeared it stays appeared.
    pub async fn poll(&mut self, root: u32) -> Option<bool> {
        let every = poll_every(self.created.elapsed());
        if self.window == Some(true) || self.last.is_some_and(|last| last.elapsed() < every) {
            return self.window;
        }
        self.last = Some(std::time::Instant::now());
        let xprop = self.xprop.clone()?;
        let game = crate::game_program::descendants(Path::new("/proc"), root);
        for (display, authority) in displays(Path::new("/proc"), &game) {
            let Some(pids) = focusable_pids(&xprop, &display, authority.as_deref()).await else {
                continue;
            };
            let appeared = pids.iter().any(|pid| game.contains(pid));
            self.window = Some(appeared || self.window == Some(true));
            if appeared {
                break;
            }
        }
        self.window
    }
}

/// shortcut: past the start checks a window that shows and closes within one slow poll is
/// missed, so that rare game counts as never shown; poll on exit too if that ever matters.
fn poll_every(since_created: Duration) -> Duration {
    if since_created < POLL_FAST_FOR {
        POLL_EVERY
    } else {
        POLL_SLOW
    }
}

/// Distinct `DISPLAY` (with its `XAUTHORITY`) of the game's processes. Only those two
/// variables are read; the environment is never logged.
fn displays(proc: &Path, game: &[u32]) -> Vec<(String, Option<String>)> {
    let mut found = Vec::new();
    for pid in game {
        let Some(pair) = environ_display(proc, *pid) else {
            continue;
        };
        if !found.contains(&pair) && found.len() < 8 {
            found.push(pair);
        }
    }
    found
}

fn environ_display(proc: &Path, pid: u32) -> Option<(String, Option<String>)> {
    let environ = std::fs::read(proc.join(pid.to_string()).join("environ")).ok()?;
    let variable = |name: &[u8]| {
        environ
            .split(|b| *b == 0)
            .find_map(|pair| pair.strip_prefix(name))
            .and_then(|value| String::from_utf8(value.to_vec()).ok())
    };
    let display = variable(b"DISPLAY=").filter(|d| valid_display(d))?;
    Some((display, variable(b"XAUTHORITY=")))
}

fn valid_display(display: &str) -> bool {
    display.len() <= 64
        && display.starts_with(':')
        && display[1..]
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.')
}

/// The pids of the display's focusable windows; `None` when the display has no such list.
async fn focusable_pids(xprop: &Path, display: &str, authority: Option<&str>) -> Option<Vec<u32>> {
    let mut command = tokio::process::Command::new(xprop);
    command
        .args(["-display", display, "-root", PROPERTY])
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(authority) = authority {
        command.env("XAUTHORITY", authority);
    }
    let output = tokio::time::timeout(Duration::from_secs(1), command.output())
        .await
        .ok()?
        .ok()?;
    output
        .status
        .success()
        .then(|| parse(&String::from_utf8_lossy(&output.stdout)))
        .flatten()
}

/// `GAMESCOPE_FOCUSABLE_WINDOWS(CARDINAL) = 4194306, 769, 12345` lists triples.
fn parse(text: &str) -> Option<Vec<u32>> {
    let (name, values) = text.trim().split_once('=')?;
    if !name.trim().starts_with(PROPERTY) {
        return None;
    }
    let numbers = values
        .split(',')
        .map(|value| value.trim().parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();
    Some(
        numbers
            .as_chunks::<3>()
            .0
            .iter()
            .map(|[_, _, pid]| *pid)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::{fs::PermissionsExt, process::CommandExt};

    fn fake_xprop(dir: &Path, output: &str) -> PathBuf {
        let path = dir.join("xprop");
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\n[ \"$*\" = \"-display :77 -root {PROPERTY}\" ] || exit 3\nprintf '%s\\n' \"{output}\"\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
    fn game() -> std::process::Child {
        std::process::Command::new("/bin/sleep")
            .arg("30")
            .env_clear()
            .env("DISPLAY", ":77")
            .process_group(0)
            .spawn()
            .unwrap()
    }

    #[tokio::test]
    async fn the_game_window_is_seen_through_gamescope_focusable_windows() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = game();
        let root = child.id();
        let xprop = fake_xprop(
            dir.path(),
            &format!("{PROPERTY}(CARDINAL) = 4194306, 769, {root}"),
        );
        let mut watch = Watch::new(Some(xprop));
        assert_eq!(watch.poll(root).await, Some(true));
        assert!(playing_due(watch.window(), Duration::ZERO));
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Wine starts every program in a group of its own; its window is the game's all the same.
    #[tokio::test]
    async fn a_window_of_a_program_in_its_own_process_group_is_the_game() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("/bin/bash")
            .args(["-c", "set -m; /bin/sleep 30 & echo $!; wait"])
            .env_clear()
            .env("DISPLAY", ":77")
            .process_group(0)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let out = child.stdout.as_mut().unwrap();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(out), &mut line).unwrap();
        let game: i32 = line.trim().parse().unwrap();
        assert_eq!(unsafe { libc::getpgid(game) }, game, "it left the group");
        let xprop = fake_xprop(
            dir.path(),
            &format!("{PROPERTY}(CARDINAL) = 4194306, 769, {game}"),
        );
        let mut watch = Watch::new(Some(xprop));
        assert_eq!(watch.poll(child.id()).await, Some(true));
        unsafe { libc::kill(game, libc::SIGKILL) };
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[tokio::test]
    async fn another_process_window_or_no_list_is_not_the_game() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = game();
        let root = child.id();
        let other = fake_xprop(
            dir.path(),
            &format!("{PROPERTY}(CARDINAL) = 4194306, 769, 1"),
        );
        let mut watch = Watch::new(Some(other));
        assert_eq!(watch.poll(root).await, Some(false));
        assert!(!playing_due(watch.window(), Duration::from_secs(30)));
        assert!(playing_due(watch.window(), PLAYING_AT_THE_LATEST));
        std::fs::remove_file(dir.path().join("xprop")).unwrap();
        let missing = fake_xprop(dir.path(), &format!("{PROPERTY}:  not found."));
        let mut watch = Watch::new(Some(missing));
        assert_eq!(watch.poll(root).await, None);
        assert_eq!(Watch::new(None).poll(root).await, None);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn a_window_not_shown_past_the_start_checks_is_polled_every_five_seconds() {
        // An hour without a matching window: 7,200 polls (an xprop and a /proc walk each)
        // at 500 ms throughout, now 260 in the first 130 s and 694 after.
        let polls = |hour: Duration| {
            let (mut at, mut polls) = (Duration::ZERO, 0);
            while at < hour {
                polls += 1;
                at += poll_every(at);
            }
            polls
        };
        assert_eq!(POLL_FAST_FOR, Duration::from_secs(130));
        assert_eq!(polls(Duration::from_secs(3600)), 260 + 694);
    }

    #[test]
    fn without_a_signal_playing_comes_after_ten_seconds() {
        assert!(!playing_due(None, Duration::from_secs(9)));
        assert!(playing_due(None, PLAYING_WITHOUT_SIGNAL));
        assert!(!playing_due(Some(false), PLAYING_WITHOUT_SIGNAL));
    }

    #[test]
    fn property_parsing_takes_every_third_value() {
        assert_eq!(
            parse(&format!("{PROPERTY}(CARDINAL) = 1, 2, 3, 4, 5, 6")),
            Some(vec![3, 6])
        );
        assert_eq!(parse(&format!("{PROPERTY}(CARDINAL) = ")), Some(vec![]));
        assert_eq!(parse("OTHER(CARDINAL) = 1, 2, 3"), None);
        assert!(!valid_display(":0; rm"));
    }
}
