//! The game's own program: the launched `.exe` on Proton and Wine routes or the launched
//! native binary. Follow the game weighs size reports by it; the game-not-started
//! check counts the game as started once it runs.
use mss_session::Game;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::path::{Path, PathBuf};
use tokio::time::{Duration, Instant};

/// Store and account programs that draw their own windows before or beside a game, by the
/// name their process carries (case is ignored).
const LAUNCHERS: &[&str] = &[
    "upc.exe",
    "ubisoftconnect.exe",
    "ubisoftgamelauncher.exe",
    "uplayservice.exe",
    "uplaywebcore.exe",
    "uplay.exe",
    "eadesktop.exe",
    "ealauncher.exe",
    "eacefsubprocess.exe",
    "eabackgroundservice.exe",
    "ealocalhostsvc.exe",
    "eaconnect_microsoft.exe",
    "igoproxy.exe",
    "igoproxy64.exe",
    "link2ea.exe",
    "epicgameslauncher.exe",
    "epicwebhelper.exe",
    "battle.net.exe",
    "galaxyclient.exe",
    // The Rockstar Games Launcher's helpers; its client `Launcher.exe` counts only by path
    // (`is_launcher_at`), as many games ship their own `Launcher.exe`.
    "rockstarservice.exe",
    "rockstarsteamhelper.exe",
    "rockstarerrorhandler.exe",
    "socialclubhelper.exe",
    "launcherpatcher.exe",
    "paradox launcher.exe",
    "steam.exe",
    "steamwebhelper.exe",
];

/// Wine's own programs, which run beside every Windows game.
const WINE_PROGRAMS: &[&str] = &[
    "conhost.exe",
    "explorer.exe",
    "start.exe",
    "services.exe",
    "svchost.exe",
    "winedevice.exe",
    "plugplay.exe",
    "rpcss.exe",
    "wineboot.exe",
    "tabtip.exe",
    "winemenubuilder.exe",
];

fn is_wine_program(name: &str) -> bool {
    WINE_PROGRAMS
        .iter()
        .any(|wine| wine.eq_ignore_ascii_case(name))
}

/// A known launcher, by process name.
pub fn is_launcher(name: &str) -> bool {
    LAUNCHERS
        .iter()
        .any(|launcher| launcher.eq_ignore_ascii_case(name))
}

/// A known launcher, by the path of its program (Linux or Windows): any `is_launcher` name, and
/// `Launcher.exe` only as the Rockstar Games Launcher's client in `Rockstar Games\Launcher`.
pub fn is_launcher_at(path: &str) -> bool {
    let name = base(path);
    is_launcher(name)
        || (name.eq_ignore_ascii_case("launcher.exe")
            && path
                .to_ascii_lowercase()
                .replace('/', "\\")
                .ends_with("rockstar games\\launcher\\launcher.exe"))
}

fn base(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The launched game's own program name, where the launch names it.
pub fn game_program(game: &Game) -> Option<String> {
    program_path(game).map(|path| base(&path).to_owned())
}

/// The game's own command: inside a local Streamscope window (`streamscope ... -- <game>`) and
/// a store link's `launch-hold -- <game>`, not the compositor or the hold.
fn game_command(game: &Game) -> (&Path, &[String]) {
    let (mut executable, mut args) = (game.executable.as_path(), game.args.as_slice());
    let compositor = executable
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| crate::launch_resolver::COMPOSITORS.contains(&name));
    if let Some(at) = compositor
        .then(|| args.iter().position(|arg| arg == "--"))
        .flatten()
        .filter(|at| at + 1 < args.len())
    {
        (executable, args) = (Path::new(&args[at + 1]), &args[at + 2..]);
    }
    if let [hold, separator, inner, rest @ ..] = args
        && hold == "launch-hold"
        && separator == "--"
    {
        (executable, args) = (Path::new(inner), rest);
    }
    (executable, args)
}

/// The launched game's own program as the launch names it: the first `.exe` argument, else the
/// executable unless it only starts another program.
fn program_path(game: &Game) -> Option<String> {
    let exe = |text: &str| text.to_ascii_lowercase().ends_with(".exe");
    let (executable, args) = game_command(game);
    if let Some(arg) = args.iter().find(|arg| exe(arg)) {
        return Some(arg.clone());
    }
    let name = executable.file_name()?.to_str()?;
    let starter = matches!(
        name,
        "steam"
            | "steam.sh"
            | "sh"
            | "bash"
            | "env"
            | "flatpak"
            | "proton"
            | "umu-run"
            | "wine"
            | "wine64"
    ) || name.ends_with(".sh");
    (!starter).then(|| name.to_owned())
}

/// The program whose running is the started signal: the game's own program, unless the launch
/// names a launcher or one of Wine's programs. `None`: nothing to watch.
pub fn start_program(game: &Game) -> Option<String> {
    let path = program_path(game).filter(|path| !is_launcher_at(path))?;
    Some(base(&path).to_owned()).filter(|name| !is_wine_program(name))
}

/// The store launcher a launch hands a game to (Ubisoft Connect with `uplay://launch/<id>/0`):
/// a known launcher followed by an argument. A launcher opened on its own (a launcher session)
/// is `None`: it stays open for the owner to pick a game. The launcher's path as launched, so
/// `LauncherLeft` can tell the Rockstar launcher's `Launcher.exe` from a game's own.
pub fn store_launcher_program(game: &Game) -> Option<String> {
    if link_launch(game) {
        return Some("steam.exe".into());
    }
    let path = program_path(game).filter(|path| is_launcher_at(path))?;
    let at = game.args.iter().position(|arg| *arg == path)?;
    (at + 1 < game.args.len()).then_some(path)
}

/// A Proton launch of a store link (`steam2ea://launchgame/<app>`): no `.exe` names the
/// game. Proton's `steam.exe` opens the link and exits; the store's launcher (the EA app)
/// starts the game, so it counts as a launch of `steam.exe` handing a game to a launcher.
pub fn link_launch(game: &Game) -> bool {
    !game
        .args
        .iter()
        .any(|arg| arg.to_ascii_lowercase().ends_with(".exe"))
        && game
            .args
            .iter()
            .any(|arg| mygs_runners::is_launch_link(arg))
}

/// The program a process runs, from its `/proc/<pid>/cmdline`: the last part of `argv[0]`,
/// split on `/` or `\` (Wine sets `argv[0]` to the Windows path of the `.exe`). Not `comm`,
/// which the kernel cuts to 15 characters.
pub fn program_name(cmdline: &[u8]) -> Option<&str> {
    let first = cmdline.split(|b| *b == 0).next()?;
    let name = std::str::from_utf8(first)
        .ok()?
        .rsplit(['/', '\\'])
        .next()?;
    (!name.is_empty()).then_some(name)
}

/// Whether a process's cmdline runs `program` (any case). Besides `argv[0]` itself, Wine splits
/// an unquoted Windows path with spaces into several parts, and a launcher may name the
/// program without its `.exe`: the parts up to the first one ending in `.exe` are joined
/// again, only when `argv[0]` is a Windows path, so a native process (the compositor, umu-run,
/// Proton's python) that has the game's path among its arguments is not the game. Later
/// arguments never count, so Proton's `steam.exe <game path>` is not the game.
pub fn runs_program(cmdline: &[u8], program: &str) -> bool {
    let same = |name: &str| {
        name.eq_ignore_ascii_case(program)
            || program
                .len()
                .checked_sub(4)
                .filter(|_| program.to_ascii_lowercase().ends_with(".exe"))
                .is_some_and(|stem| name.eq_ignore_ascii_case(&program[..stem]))
    };
    if program_name(cmdline).is_some_and(same) {
        return true;
    }
    let parts: Vec<&str> = cmdline
        .split(|b| *b == 0)
        .map_while(|part| std::str::from_utf8(part).ok())
        .filter(|part| !part.is_empty())
        .collect();
    if !parts.first().is_some_and(|first| first.contains('\\')) {
        return false;
    }
    let Some(end) = parts
        .iter()
        .position(|part| part.to_ascii_lowercase().ends_with(".exe"))
    else {
        return false;
    };
    end > 0
        && parts[..=end]
            .join(" ")
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(same)
}

/// The processes that run `program` as `root` or one of its descendants under `proc`. The
/// guard is a subreaper, so a Wine process that left its parent is still found below it.
pub fn runs_under(proc: &Path, root: u32, program: &str) -> Vec<u32> {
    let mut found = descendants(proc, root);
    found.retain(|pid| cmdline(proc, *pid).is_some_and(|cmdline| runs_program(&cmdline, program)));
    found
}

/// Descendants of `root` that run a Windows program inside `folder` (Wine's `Z:` drive).
fn runs_in(proc: &Path, root: u32, folder: &Path) -> Vec<u32> {
    let folder = folder
        .to_string_lossy()
        .trim_end_matches('/')
        .to_ascii_lowercase()
        + "/";
    let mut found = descendants(proc, root);
    found.retain(|pid| {
        cmdline(proc, *pid)
            .and_then(|cmdline| windows_path(&cmdline))
            .and_then(|path| {
                let path = path.to_ascii_lowercase().replace('\\', "/");
                path.strip_prefix("z:")
                    .map(|unix| unix.starts_with(&folder))
            })
            .unwrap_or(false)
    });
    found
}

fn cmdline(proc: &Path, pid: u32) -> Option<Vec<u8>> {
    std::fs::read(proc.join(pid.to_string()).join("cmdline")).ok()
}

/// `root` and its descendants under `proc`; empty when `proc` cannot be listed.
pub(crate) fn descendants(proc: &Path, root: u32) -> Vec<u32> {
    Parents::default().descendants(proc, root)
}

/// `root` and every process under it; None when `proc` cannot be listed or `root` is gone.
pub(crate) fn try_descendants(proc: &Path, root: u32) -> Option<Vec<u32>> {
    let (found, alive) = Parents::default().tree(proc, root)?;
    alive.then_some(found)
}

/// The parent of every process, kept between looks for a caller that looks often. A process
/// gets another parent only when its parent ends, so a look reads just the new processes and
/// those whose parent is gone. Children of an ended but unreaped parent still count as its own.
/// shortcut: a pid reused between two looks keeps its old parent, fine while looks are close.
#[derive(Default)]
pub(crate) struct Parents(BTreeMap<u32, u32>);

impl Parents {
    /// `root` and its descendants under `proc`, as `descendants` finds them.
    pub(crate) fn descendants(&mut self, proc: &Path, root: u32) -> Vec<u32> {
        self.tree(proc, root)
            .map_or_else(Vec::new, |(found, _)| found)
    }

    /// The same, and whether `proc` lists `root`; None when `proc` cannot be listed.
    fn tree(&mut self, proc: &Path, root: u32) -> Option<(Vec<u32>, bool)> {
        let listed: BTreeSet<u32> = std::fs::read_dir(proc)
            .ok()?
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .collect();
        let alive = listed.contains(&root);
        // Parent 0 is outside this pid namespace, or none.
        self.0
            .retain(|pid, ppid| listed.contains(pid) && (*ppid == 0 || listed.contains(ppid)));
        for pid in listed {
            if let Entry::Vacant(new) = self.0.entry(pid)
                && let Some(ppid) = parent(proc, pid)
            {
                new.insert(ppid);
            }
        }
        let mut found = vec![root];
        let mut next = 0;
        while next < found.len() {
            let parent = found[next];
            for (pid, ppid) in &self.0 {
                if *ppid == parent && !found.contains(pid) {
                    found.push(*pid);
                }
            }
            next += 1;
        }
        Some((found, alive))
    }
}

fn parent(proc: &Path, pid: u32) -> Option<u32> {
    parent_of(&std::fs::read_to_string(proc.join(pid.to_string()).join("stat")).ok()?)
}

/// The parent pid in a `stat` line: the name may hold spaces and parentheses, so fields
/// are counted after its last `)`.
pub(crate) fn parent_of(stat: &str) -> Option<u32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// The Windows program a Wine process runs. Wine sets `argv[0]` to the `.exe`'s Windows path,
/// so a process whose `argv[0]` has no `\` is native (Proton's script, wineserver): `None`.
fn windows_path(cmdline: &[u8]) -> Option<String> {
    let parts: Vec<&str> = cmdline
        .split(|b| *b == 0)
        .map_while(|part| std::str::from_utf8(part).ok())
        .filter(|part| !part.is_empty())
        .collect();
    if !parts.first()?.contains('\\') {
        return None;
    }
    let end = parts
        .iter()
        .position(|part| part.to_ascii_lowercase().ends_with(".exe"))
        .unwrap_or(0);
    Some(parts[..=end].join(" "))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Left {
    /// The game's own program runs.
    Game,
    /// Only store launchers run, beside Wine's own programs and native helpers.
    Launchers,
    /// Another Windows program runs, or no launcher is left.
    Other,
}

/// What runs below `root`, by Windows program name; it only decides, nothing is stopped by name.
/// Without `program` (a launch of the store's own launcher) any other Windows program is the
/// game.
fn left(proc: &Path, root: u32, program: Option<&str>) -> Left {
    let mut launcher = false;
    for pid in descendants(proc, root) {
        let Some(cmdline) = cmdline(proc, pid) else {
            continue;
        };
        let Some(path) = windows_path(&cmdline) else {
            continue;
        };
        let name = base(&path);
        // The navigation helper is a Wine system process. It cannot
        // establish that a game or store launcher is still running.
        if name.eq_ignore_ascii_case("mynav.exe") {
            continue;
        }
        if program.is_some_and(|program| runs_program(&cmdline, program)) {
            return Left::Game;
        }
        if is_launcher_at(&path) {
            launcher = true;
        } else if !is_wine_program(name) {
            return if program.is_some() {
                Left::Other
            } else {
                Left::Game
            };
        }
    }
    if launcher {
        Left::Launchers
    } else {
        Left::Other
    }
}

/// How long only store launchers may run after the game's own program exited.
pub const LAUNCHER_GRACE: Duration = Duration::from_secs(30);

/// A Windows game whose own `.exe` exited while only its store launcher stays (Ubisoft Connect
/// after a failed start): the session ends once that held for `LAUNCHER_GRACE`, and not
/// before `not_before`, so a launcher that runs a stub of the `.exe` and starts it again later
/// within the start limit keeps working. Looked for at most once a second.
///
/// A launch of a store's own launcher (Ubisoft Connect with `uplay://launch/<id>/0`, for a
/// Ubisoft store game) has no program of its own: any other Windows program is the game, and
/// only the launcher left after it is the normal end of play (`store_launcher`).
pub struct LauncherLeft {
    proc: PathBuf,
    root: u32,
    /// Only a `.exe`: a native game has no Wine launcher to wait for.
    program: Option<String>,
    store_launcher: bool,
    not_before: Instant,
    game_seen: bool,
    since: Option<Instant>,
    next: Instant,
}

impl LauncherLeft {
    /// `program`: the launch's `start_program`, else its `store_launcher_program`.
    pub fn new(proc: &Path, root: u32, program: Option<String>, not_before: Instant) -> Self {
        let program = program
            .filter(|name| name.to_ascii_lowercase().ends_with(".exe") && !is_wine_program(name));
        Self {
            proc: proc.to_owned(),
            root,
            store_launcher: program.as_deref().is_some_and(is_launcher_at),
            program,
            not_before,
            game_seen: false,
            since: None,
            next: Instant::now(),
        }
    }

    /// Whether the session should end now.
    pub fn over(&mut self) -> bool {
        let now = Instant::now();
        let Some(program) = self.program.as_deref().filter(|_| now >= self.next) else {
            return false;
        };
        self.next = now + Duration::from_secs(1);
        let program = (!self.store_launcher).then_some(program);
        match left(&self.proc, self.root, program) {
            Left::Game => {
                self.game_seen = true;
                self.since = None;
            }
            Left::Launchers if self.game_seen => {
                self.since.get_or_insert(now);
            }
            _ => self.since = None,
        }
        self.since
            .is_some_and(|since| now >= since + LAUNCHER_GRACE && now >= self.not_before)
    }

    /// The launch ran the store's own launcher, so it staying after the game is a normal quit.
    pub fn store_launcher(&self) -> bool {
        self.store_launcher
    }
}

/// Since when the game's own program runs below `root`, looked for at most once a second. Seen
/// running, the game started. A new process of the program sets it again, also when the
/// earlier one still runs or exited between two looks: a launcher such as Ubisoft Connect runs
/// the game's `.exe` as a short stub first and starts it again later. A program that exits
/// clears it. A zombie has an empty cmdline, so an exited program drops out at once.
pub struct ProgramStart {
    proc: PathBuf,
    root: u32,
    program: Option<String>,
    /// A store-link launch names no program: any Windows program in the game's
    /// installation is the game (Unravel Two's `UnravelTwo.exe`, started by the EA app).
    folder: Option<PathBuf>,
    seen: Option<Instant>,
    pids: Vec<u32>,
    next: Instant,
}

impl ProgramStart {
    pub fn new(proc: &Path, root: u32, program: Option<String>) -> Self {
        Self {
            proc: proc.to_owned(),
            root,
            program,
            folder: None,
            seen: None,
            pids: Vec::new(),
            next: Instant::now(),
        }
    }

    /// For `game`: its `start_program`, else for a link launch its installation folder (`cwd`).
    pub fn for_game(proc: &Path, root: u32, game: &Game) -> Self {
        let mut start = Self::new(proc, root, start_program(game));
        if start.program.is_none() && link_launch(game) {
            start.folder = game.cwd.clone();
        }
        start
    }

    pub fn seen(&mut self) -> Option<Instant> {
        let now = Instant::now();
        if now >= self.next && (self.program.is_some() || self.folder.is_some()) {
            self.next = now + Duration::from_secs(1);
            let pids = match (&self.program, &self.folder) {
                (Some(program), _) => runs_under(&self.proc, self.root, program),
                (None, Some(folder)) => runs_in(&self.proc, self.root, folder),
                (None, None) => Vec::new(),
            };
            // shortcut: a pid reused within one second looks like the same process.
            let started = pids.iter().any(|pid| !self.pids.contains(pid));
            self.seen = match (pids.is_empty(), started) {
                (true, _) => None,
                (false, true) => Some(now),
                (false, false) => self.seen,
            };
            self.pids = pids;
        }
        self.seen
    }

    /// Whether the game's own program runs now; `None` when the program is unknown, so there
    /// is nothing to watch.
    pub fn running(&mut self) -> Option<bool> {
        let seen = self.seen().is_some();
        (self.program.is_some() || self.folder.is_some()).then_some(seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(executable: &str, args: &[&str]) -> Game {
        Game {
            id: "g".into(),
            name: "G".into(),
            executable: executable.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: None,
            env: Default::default(),
            process_visibility: Default::default(),
        }
    }

    fn add(proc: &Path, pid: u32, ppid: u32, cmdline: &[u8]) {
        let dir = proc.join(pid.to_string());
        std::fs::create_dir(&dir).unwrap();
        // The kernel's comm: at most 15 characters.
        let comm: String = program_name(cmdline)
            .unwrap_or("x")
            .chars()
            .take(15)
            .collect();
        std::fs::write(
            dir.join("stat"),
            format!("{pid} ({comm}) S {ppid} {pid} {pid} 0"),
        )
        .unwrap();
        std::fs::write(dir.join("cmdline"), cmdline).unwrap();
    }

    #[test]
    fn kept_parents_follow_new_ended_and_reparented_processes() {
        let proc = procfs(&[
            (1, 0, b"init"),
            (10, 1, b"proton"),
            (11, 10, b"sh"),
            (12, 11, b"wine"),
            (20, 1, b"other"),
        ]);
        let proc = proc.path();
        let mut parents = Parents::default();
        let mut look = || {
            let found = parents.descendants(proc, 10);
            assert_eq!(found, descendants(proc, 10));
            found
        };
        assert_eq!(look(), [10, 11, 12]);
        // Only a new process is read: one already known keeps its parent.
        std::fs::remove_file(proc.join("20/stat")).unwrap();
        add(proc, 13, 12, b"game");
        assert_eq!(look(), [10, 11, 12, 13]);
        // 11 ends: the subreaper 10 inherits its child.
        std::fs::remove_dir_all(proc.join("11")).unwrap();
        std::fs::write(proc.join("12/stat"), "12 (wine) S 10 12 12 0").unwrap();
        assert_eq!(look(), [10, 12, 13]);
        std::fs::remove_dir_all(proc.join("12")).unwrap();
        std::fs::write(proc.join("13/stat"), "13 (game) S 1 13 13 0").unwrap();
        assert_eq!(look(), [10]);
    }

    /// A fake `/proc`: (pid, ppid, cmdline).
    fn procfs(processes: &[(u32, u32, &[u8])]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (pid, ppid, cmdline) in processes {
            add(root.path(), *pid, *ppid, cmdline);
        }
        root
    }

    #[test]
    fn the_program_name_is_argv0_on_either_path_style_and_whole() {
        assert_eq!(
            program_name(b"C:\\Games\\Rayman\\RaymanLegendsRetold_steam.exe\0-arg\0"),
            Some("RaymanLegendsRetold_steam.exe")
        );
        assert_eq!(
            program_name(b"/home/a/games/Rayman/RaymanLegendsRetold_steam.exe\0"),
            Some("RaymanLegendsRetold_steam.exe")
        );
        assert_eq!(program_name(b"./portal2_linux\0"), Some("portal2_linux"));
        assert_eq!(program_name(b""), None);
    }

    #[test]
    fn an_unquoted_path_with_spaces_or_a_bare_name_still_runs_the_program() {
        let game = "RaymanLegendsRetold_steam.exe";
        assert!(runs_program(
            b"Z:\\home\\a\\common\\Rayman\0Legends\0Retold\\RaymanLegendsRetold_steam.exe\0-x\0",
            game
        ));
        assert!(runs_program(b"RaymanLegendsRetold_steam\0-x\0", game));
        assert!(runs_program(
            b"C:\\G\\raymanlegendsretold_steam.EXE\0",
            game
        ));
        // A later argument naming the game is not the game.
        assert!(!runs_program(
            b"C:\\windows\\system32\\steam.exe\0C:\\G\\RaymanLegendsRetold_steam.exe\0",
            game
        ));
        assert!(!runs_program(b"Z:\\a\\Rayman\0Origins.exe\0", game));
        assert!(!runs_program(b"", game));
        // Native processes that carry the game's path as an argument are not the game.
        assert!(!runs_program(
            b"/opt/streamscope\0-W\0800\0--\0/usr/bin/umu-run\0/g/RaymanLegendsRetold_steam.exe\0-uplay_steam_mode\0",
            game
        ));
        assert!(!runs_program(
            b"python3\0/opt/proton\0waitforexitandrun\0Z:\\g\\RaymanLegendsRetold_steam.exe\0",
            game
        ));
    }

    #[test]
    fn a_stat_line_names_its_parent() {
        assert_eq!(parent_of("7 (a) b (c)) S 42 7 7 0"), Some(42));
        assert_eq!(parent_of("garbage"), None);
    }

    #[test]
    fn the_game_program_is_found_below_the_root_by_full_name_and_any_case() {
        let proc = procfs(&[
            (10, 1, b"/usr/bin/myhost\0"),
            (11, 10, b"python3\0/opt/proton\0waitforexitandrun\0"),
            // Left its parent: the subreaper root adopted it.
            (12, 10, b"C:\\Ubisoft\\RAYMANLEGENDSRETOLD_STEAM.EXE\0"),
            // Another launch's process outside the root.
            (20, 1, b"C:\\Other\\Other.exe\0"),
        ]);
        assert_eq!(
            runs_under(proc.path(), 10, "RaymanLegendsRetold_steam.exe"),
            vec![12]
        );
        assert!(runs_under(proc.path(), 11, "RaymanLegendsRetold_steam.exe").is_empty());
        assert!(runs_under(proc.path(), 10, "Other.exe").is_empty());
        // The kernel's 15-character comm never names the game.
        assert!(runs_under(proc.path(), 10, "RaymanLegendsRe").is_empty());
    }

    #[test]
    fn launcher_processes_do_not_start_the_game_limit() {
        let proc = procfs(&[
            (10, 1, b"/usr/bin/myhost\0"),
            (11, 10, b"C:\\Program Files (x86)\\Ubisoft\\upc.exe\0"),
            (
                12,
                10,
                b"C:\\Program Files (x86)\\Ubisoft\\UplayWebCore.exe\0",
            ),
            (13, 10, b"C:\\windows\\system32\\steam.exe\0"),
            (14, 10, b"C:\\windows\\system32\\conhost.exe\0"),
        ]);
        let rayman = game(
            "/opt/proton",
            &[
                "waitforexitandrun",
                "/games/Rayman/RaymanLegendsRetold_steam.exe",
            ],
        );
        let program = start_program(&rayman);
        assert_eq!(program.as_deref(), Some("RaymanLegendsRetold_steam.exe"));
        assert_eq!(
            ProgramStart::new(proc.path(), 10, program).running(),
            Some(false)
        );
        // A launch that names a launcher or Wine's own program has nothing to watch.
        for named in ["/x/upc.exe", "/x/Steam.exe", "/x/explorer.exe"] {
            assert_eq!(start_program(&game("/opt/proton", &["run", named])), None);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_sight_is_looked_for_once_a_second_and_kept_while_the_program_runs() {
        let proc = procfs(&[(10, 1, b"/usr/bin/myhost\0")]);
        let mut start = ProgramStart::new(proc.path(), 10, Some("Game.exe".into()));
        assert_eq!(start.seen(), None);
        add(proc.path(), 11, 10, b"Z:\\games\\Game.exe\0");
        // Within the second it is not looked for again.
        assert_eq!(start.seen(), None);
        tokio::time::advance(Duration::from_secs(1)).await;
        let seen = start.seen().unwrap();
        tokio::time::advance(Duration::from_secs(5)).await;
        assert_eq!(start.seen(), Some(seen));
        assert_eq!(start.running(), Some(true));
        // Unknown program: never seen, nothing to watch.
        assert_eq!(ProgramStart::new(proc.path(), 10, None).seen(), None);
        assert_eq!(ProgramStart::new(proc.path(), 10, None).running(), None);
    }

    /// The 10 Dec cold Rayman Legends Retold launch: the `.exe` runs as a stub at 3 s and exits
    /// (a zombie, empty cmdline), Ubisoft Connect runs, the `.exe` starts again at 18 s.
    #[tokio::test(start_paused = true)]
    async fn a_program_that_exits_and_starts_again_is_counted_from_its_latest_start() {
        let proc = procfs(&[(10, 1, b"/usr/bin/myhost\0")]);
        let spawned = Instant::now();
        let mut start = ProgramStart::new(
            proc.path(),
            10,
            Some("RaymanLegendsRetold_steam.exe".into()),
        );
        let exe = b"C:\\Rayman\\RaymanLegendsRetold_steam.exe\0";
        for second in 0..=40u64 {
            match second {
                3 => add(proc.path(), 11, 10, exe),
                // The stub exited: a zombie keeps its stat but has an empty cmdline.
                5 => std::fs::write(proc.path().join("11/cmdline"), b"").unwrap(),
                6 => {
                    add(proc.path(), 12, 10, b"C:\\Ubisoft\\upc.exe\0");
                    add(proc.path(), 13, 12, b"C:\\Ubisoft\\UplayWebCore.exe\0");
                }
                18 => add(proc.path(), 14, 12, exe),
                _ => {}
            }
            let seen = start.seen();
            if second == 4 {
                assert_eq!(seen, Some(spawned + Duration::from_secs(3)));
            }
            if second == 10 {
                assert_eq!(seen, None);
            }
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert_eq!(start.seen(), Some(spawned + Duration::from_secs(18)));
    }

    /// The stub exits and the launcher starts the `.exe` again between two looks, or starts it
    /// while the stub still runs: the sight counts from the new process.
    #[tokio::test(start_paused = true)]
    async fn a_new_process_of_the_program_between_looks_restarts_the_sight() {
        let proc = procfs(&[(10, 1, b"/usr/bin/myhost\0")]);
        let spawned = Instant::now();
        let mut start = ProgramStart::new(proc.path(), 10, Some("Game.exe".into()));
        add(proc.path(), 11, 10, b"C:\\Game.exe\0");
        assert_eq!(start.seen(), Some(spawned));
        tokio::time::advance(Duration::from_secs(1)).await;
        // The stub exited and a new process started within the same second.
        std::fs::write(proc.path().join("11/cmdline"), b"").unwrap();
        add(proc.path(), 12, 10, b"C:\\Game.exe\0");
        assert_eq!(start.seen(), Some(spawned + Duration::from_secs(1)));
        tokio::time::advance(Duration::from_secs(1)).await;
        // A third process while the second still runs.
        add(proc.path(), 13, 10, b"C:\\Game.exe\0");
        assert_eq!(start.seen(), Some(spawned + Duration::from_secs(2)));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(start.seen(), Some(spawned + Duration::from_secs(2)));
    }

    const RAYMAN: &[u8] =
        b"Z:\\home\\a\\common\\4315530\\Rayman_Origins_Enhanced_Edition.exe\0-uplay_steam_mode\0";

    /// The 11 Dec Rayman Origins Enhanced Edition launch: Proton's script and Wine's programs
    /// under the guard, the game's `.exe` starts Ubisoft Connect and exits; `upc.exe` stays.
    /// Returns the second the session ended, if it did within 300 s.
    async fn ended_at(left_behind: &[u8], game_stays: bool) -> Option<u64> {
        let proc = procfs(&[
            (10, 1, b"/usr/bin/myhost\0"),
            // Native: its game argument never counts as the game.
            (
                11,
                10,
                b"python3\0/opt/proton/proton\0waitforexitandrun\0/home/a/common/4315530/Rayman_Origins_Enhanced_Edition.exe\0",
            ),
            (12, 11, b"C:\\windows\\system32\\services.exe\0"),
            (13, 11, RAYMAN),
        ]);
        let not_before = Instant::now() + Duration::from_secs(120);
        let mut left = LauncherLeft::new(
            proc.path(),
            10,
            Some("Rayman_Origins_Enhanced_Edition.exe".into()),
            not_before,
        );
        for second in 0..300u64 {
            match second {
                3 => {
                    add(
                        proc.path(),
                        14,
                        13,
                        b"C:\\Program Files (x86)\\Ubisoft\\Ubisoft Game Launcher\\upc.exe\0",
                    );
                    add(proc.path(), 15, 13, left_behind);
                }
                // The game exited: a zombie has an empty cmdline.
                6 if !game_stays => std::fs::write(proc.path().join("13/cmdline"), b"").unwrap(),
                _ => {}
            }
            if left.over() {
                return Some(second);
            }
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        None
    }

    #[tokio::test(start_paused = true)]
    async fn a_game_that_exited_leaving_only_its_launcher_ends_after_the_grace_and_start_limit() {
        // Gone at 6 s, launchers only from then: 30 s grace, then held to the 120 s start limit.
        assert_eq!(
            ended_at(
                b"C:\\Program Files (x86)\\Ubisoft\\UplayWebCore.exe\0",
                false
            )
            .await,
            Some(120)
        );
    }

    #[test]
    fn mynav_does_not_keep_a_finished_game_alive() {
        // No store launcher here. A real upc.exe independently gets its grace.
        let proc = procfs(&[
            (10, 1, b"myhost\0"),
            (11, 10, b"Z:\\opt\\libexec\\mynav.exe\0"),
        ]);
        for program in [Some("game.exe"), None] {
            assert_eq!(left(proc.path(), 10, program), Left::Other);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn another_program_or_the_game_itself_keeps_the_session() {
        // A non-launcher child: the real game a stub started.
        assert_eq!(ended_at(b"C:\\Games\\RealGame.exe\0", false).await, None);
        // The game still runs beside Ubisoft Connect.
        assert_eq!(
            ended_at(
                b"C:\\Program Files (x86)\\Ubisoft\\UplayWebCore.exe\0",
                true
            )
            .await,
            None
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_launcher_that_starts_the_game_again_within_the_grace_keeps_the_session() {
        let proc = procfs(&[(10, 1, b"/usr/bin/myhost\0"), (11, 10, RAYMAN)]);
        let mut left = LauncherLeft::new(
            proc.path(),
            10,
            Some("Rayman_Origins_Enhanced_Edition.exe".into()),
            Instant::now(),
        );
        assert!(!left.over());
        add(proc.path(), 12, 10, b"C:\\Ubisoft\\upc.exe\0");
        std::fs::write(proc.path().join("11/cmdline"), b"").unwrap();
        for _ in 0..29 {
            tokio::time::advance(Duration::from_secs(1)).await;
            assert!(!left.over());
        }
        add(proc.path(), 13, 12, RAYMAN);
        for _ in 0..60 {
            tokio::time::advance(Duration::from_secs(1)).await;
            assert!(!left.over());
        }
        // A native game has no Wine launcher to wait for.
        assert!(
            LauncherLeft::new(proc.path(), 10, Some("game".into()), Instant::now())
                .program
                .is_none()
        );
    }

    /// A Ubisoft store game: the launch runs Ubisoft Connect with `uplay://launch/<id>/0`, the
    /// game is whatever else Connect starts, and Connect staying after the game quit is the
    /// normal end. Before any game ran, Connect alone (signing in) keeps the session.
    #[tokio::test(start_paused = true)]
    async fn the_stores_own_launcher_left_after_its_game_is_a_normal_quit() {
        const CONNECT: &[u8] =
            b"C:\\Program Files (x86)\\Ubisoft\\Ubisoft Game Launcher\\UbisoftConnect.exe\0uplay://launch/635/0\0";
        let proc = procfs(&[
            (10, 1, b"/usr/bin/myhost\0"),
            (11, 10, CONNECT),
            (12, 11, b"C:\\Ubisoft\\upc.exe\0"),
        ]);
        let mut left = LauncherLeft::new(
            proc.path(),
            10,
            Some("UbisoftConnect.exe".into()),
            Instant::now() + Duration::from_secs(120),
        );
        assert!(left.store_launcher());
        for _ in 0..200 {
            assert!(!left.over(), "Connect alone ended the session");
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        add(
            proc.path(),
            13,
            12,
            b"C:\\Games\\Rayman Legends\\Rayman Legends.exe\0",
        );
        for _ in 0..60 {
            assert!(!left.over(), "the game was still running");
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        std::fs::write(proc.path().join("13/cmdline"), b"").unwrap();
        let mut ended = None;
        for second in 0..60u64 {
            if left.over() {
                ended = Some(second);
                break;
            }
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert_eq!(ended, Some(LAUNCHER_GRACE.as_secs()));
        // A game launched directly keeps the failed-start meaning.
        let direct = LauncherLeft::new(proc.path(), 10, Some("Game.exe".into()), Instant::now());
        assert!(!direct.store_launcher());
    }

    /// An EA app game: the launch runs `EALauncher.exe` with an `origin2://` link, and the EA
    /// app with its helpers staying after the game quit is the normal end.
    #[tokio::test(start_paused = true)]
    async fn the_ea_app_left_after_its_game_is_a_normal_quit() {
        let app = |exe: &str, arg: &str| {
            format!("C:\\Program Files\\Electronic Arts\\EA Desktop\\EA Desktop\\{exe}\0{arg}")
                .into_bytes()
        };
        let launcher = app(
            "EALauncher.exe",
            "origin2://game/launch?offerIds=1035052&autoDownload=1\0",
        );
        let (desktop, service) = (app("EADesktop.exe", ""), app("EABackgroundService.exe", ""));
        let (localhost, cef) = (
            app("EALocalHostSvc.exe", ""),
            app("EACefSubProcess.exe", "--type=renderer\0"),
        );
        let proc = procfs(&[
            (10, 1, b"/usr/bin/myhost\0"),
            (11, 10, launcher.as_slice()),
            (12, 11, desktop.as_slice()),
            (13, 12, service.as_slice()),
            (14, 12, localhost.as_slice()),
            (15, 12, cef.as_slice()),
        ]);
        let exe = "/env/drive_c/Program Files/Electronic Arts/EA Desktop/EA Desktop/EALauncher.exe";
        let program = store_launcher_program(&game("/usr/bin/umu-run", &[exe, "origin2://x"]));
        assert_eq!(program.as_deref(), Some(exe));
        let mut left = LauncherLeft::new(proc.path(), 10, program, Instant::now());
        assert!(left.store_launcher());
        for _ in 0..60 {
            assert!(!left.over(), "the EA app alone ended the session");
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        add(
            proc.path(),
            16,
            12,
            b"C:\\Program Files\\EA Games\\Titanfall2\\Titanfall2.exe\0",
        );
        assert!(!left.over(), "the game was still running");
        std::fs::write(proc.path().join("16/cmdline"), b"").unwrap();
        let mut ended = None;
        for second in 0..60u64 {
            tokio::time::advance(Duration::from_secs(1)).await;
            if left.over() {
                ended = Some(second);
                break;
            }
        }
        assert!(ended.is_some(), "the EA app's helpers kept the session");
    }

    /// A Steam copy whose launch entry is a link: Proton's steam.exe opens it and exits,
    /// the EA app it started is adopted by the guard and starts the game. The EA app alone
    /// keeps the session; once the game ran and quit, the EA app staying is a normal quit.
    #[tokio::test(start_paused = true)]
    async fn a_link_launch_starts_when_a_program_of_its_installation_runs() {
        let link = "steam2ea://launchgame/1225570?platform=steam&theme=un2";
        let mut launch = game("/steam/Proton/proton", &["waitforexitandrun", link]);
        launch.cwd = Some("/games/steamapps/common/1225570".into());
        let desktop =
            b"C:\\Program Files\\Electronic Arts\\EA Desktop\\EA Desktop\\EADesktop.exe\0";
        let proc = procfs(&[(10, 1, b"/usr/bin/myhost\0"), (12, 10, desktop.as_slice())]);
        let mut start = ProgramStart::for_game(proc.path(), 10, &launch);
        assert_eq!(
            start.running(),
            Some(false),
            "the EA app alone is not the game"
        );
        // A folder whose name only starts the same is another game.
        add(
            proc.path(),
            15,
            12,
            b"Z:\\games\\steamapps\\common\\12255701\\Other.exe\0",
        );
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(start.running(), Some(false));
        add(
            proc.path(),
            16,
            12,
            b"Z:\\games\\steamapps\\common\\1225570\\UnravelTwo.exe\0",
        );
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(start.running(), Some(true));
        // In the local Streamscope window under the link hold (the campaign's 120 s kill): the
        // compositor and the hold are not the game, the installation still is.
        let mut window = game(
            "/opt/mygs/streamscope",
            &[
                "-W",
                "1280",
                "--",
                "/opt/mygs/myhost",
                "launch-hold",
                "--",
                "/steam/Proton/proton",
                "waitforexitandrun",
                link,
            ],
        );
        window.cwd = launch.cwd.clone();
        assert_eq!(start_program(&window), None);
        assert_eq!(
            ProgramStart::for_game(proc.path(), 10, &window).running(),
            Some(true)
        );
        // A program launch keeps watching its own program only.
        let exe = game(
            "/steam/Proton/proton",
            &["waitforexitandrun", "/g/Game.exe"],
        );
        assert_eq!(
            ProgramStart::for_game(proc.path(), 10, &exe).running(),
            Some(false)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_steam_link_launch_ends_when_only_the_ea_app_is_left() {
        let link = "steam2ea://launchgame/1225570?platform=steam&theme=un2";
        let launch = game("/steam/Proton/proton", &["waitforexitandrun", link]);
        assert!(link_launch(&launch));
        assert_eq!(start_program(&launch), None);
        assert_eq!(
            store_launcher_program(&launch).as_deref(),
            Some("steam.exe")
        );
        let exe = game(
            "/steam/Proton/proton",
            &["waitforexitandrun", "/g/Game.exe", link],
        );
        assert!(!link_launch(&exe));
        let desktop =
            b"C:\\Program Files\\Electronic Arts\\EA Desktop\\EA Desktop\\EADesktop.exe\0";
        let link2ea = b"C:\\Program Files\\Electronic Arts\\EA Desktop\\EA Desktop\\Link2EA.exe\0";
        let proc = procfs(&[
            (10, 1, b"/usr/bin/myhost\0"),
            (12, 10, desktop.as_slice()),
            (13, 10, link2ea.as_slice()),
        ]);
        let mut left = LauncherLeft::new(
            proc.path(),
            10,
            store_launcher_program(&launch),
            Instant::now(),
        );
        assert!(left.store_launcher());
        for _ in 0..60 {
            assert!(!left.over(), "the EA app alone ended the session");
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        add(
            proc.path(),
            16,
            12,
            b"C:\\Program Files (x86)\\Steam\\steamapps\\common\\Unravel Two\\UnravelTwo.exe\0",
        );
        assert!(!left.over(), "the game was still running");
        std::fs::write(proc.path().join("16/cmdline"), b"").unwrap();
        let mut ended = None;
        for second in 0..60u64 {
            tokio::time::advance(Duration::from_secs(1)).await;
            if left.over() {
                ended = Some(second);
                break;
            }
        }
        assert!(ended.is_some(), "the EA app kept the session");
    }

    /// A Rockstar store game: `Launcher.exe -launchTitleInFolder <folder>`. The launcher's
    /// service and helpers alone keep the session; once the game ran and quit, they staying is
    /// a normal quit.
    #[tokio::test(start_paused = true)]
    async fn the_rockstar_launcher_left_after_its_game_is_a_normal_quit() {
        let proc = procfs(&[
            (10, 1, b"/usr/bin/myhost\0"),
            (
                11,
                10,
                b"C:\\Program Files\\Rockstar Games\\Launcher\\Launcher.exe\0-launchTitleInFolder\0C:\\Program Files\\Rockstar Games\\Red Dead Redemption 2\0",
            ),
            (
                12,
                11,
                b"C:\\Program Files\\Rockstar Games\\Launcher\\RockstarService.exe\0",
            ),
            (
                13,
                11,
                b"C:\\Program Files\\Rockstar Games\\Social Club\\SocialClubHelper.exe\0",
            ),
        ]);
        let mut left = LauncherLeft::new(
            proc.path(),
            10,
            Some("/env/drive_c/Program Files/Rockstar Games/Launcher/Launcher.exe".into()),
            Instant::now() + Duration::from_secs(120),
        );
        assert!(left.store_launcher());
        for _ in 0..200 {
            assert!(!left.over(), "the launcher alone ended the session");
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        add(
            proc.path(),
            14,
            11,
            b"C:\\Program Files\\Rockstar Games\\Red Dead Redemption 2\\RDR2.exe\0",
        );
        assert!(!left.over());
        tokio::time::advance(Duration::from_secs(1)).await;
        std::fs::write(proc.path().join("14/cmdline"), b"").unwrap();
        let mut ended = None;
        for second in 0..60u64 {
            if left.over() {
                ended = Some(second);
                break;
            }
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert_eq!(ended, Some(LAUNCHER_GRACE.as_secs()));
    }

    #[test]
    fn only_a_launcher_handed_a_game_is_watched_as_the_stores_launcher() {
        let connect = "/env/drive_c/Ubisoft Game Launcher/UbisoftConnect.exe";
        let umu = "/usr/bin/umu-run";
        assert_eq!(
            store_launcher_program(&game(umu, &[connect, "uplay://launch/635/0"])).as_deref(),
            Some(connect)
        );
        // Connect opened on its own stays open for the owner: a launcher session.
        assert_eq!(store_launcher_program(&game(umu, &[connect])), None);
        // A Rockstar store game: the launcher handed the game's folder.
        let rockstar = "/env/drive_c/Program Files/Rockstar Games/Launcher/Launcher.exe";
        let folder = "C:\\Program Files\\Rockstar Games\\Red Dead Redemption 2";
        assert_eq!(
            store_launcher_program(&game(umu, &[rockstar, "-launchTitleInFolder", folder]))
                .as_deref(),
            Some(rockstar)
        );
        assert_eq!(store_launcher_program(&game(umu, &[rockstar])), None);
        assert_eq!(
            store_launcher_program(&game(umu, &["/g/Game.exe", "-x"])),
            None
        );
    }

    /// A game whose own program is `Launcher.exe` outside `Rockstar Games\Launcher` is the game,
    /// not a launcher: it is watched as started, and its quit is not a launcher left behind.
    #[tokio::test(start_paused = true)]
    async fn a_games_own_launcher_exe_is_the_game() {
        let umu = "/usr/bin/umu-run";
        let own = "/games/Some Game/Launcher.exe";
        assert_eq!(
            start_program(&game(umu, &[own, "-x"])).as_deref(),
            Some("Launcher.exe")
        );
        assert_eq!(store_launcher_program(&game(umu, &[own, "-x"])), None);
        assert!(!is_launcher_at(own));
        assert!(!is_launcher_at("C:\\Games\\Launcher.exe"));
        assert!(is_launcher_at(
            "C:\\Program Files\\Rockstar Games\\Launcher\\Launcher.exe"
        ));
        assert!(is_launcher_at("/x/UbisoftConnect.exe"));
        // Its process counts as the game; with only another game's Launcher.exe left, nothing
        // is a store launcher, so the session never ends as "launcher left".
        let proc = procfs(&[
            (10, 1, b"/usr/bin/myhost\0"),
            (11, 10, b"C:\\Games\\Some Game\\Launcher.exe\0"),
        ]);
        let mut left =
            LauncherLeft::new(proc.path(), 10, Some("Launcher.exe".into()), Instant::now());
        assert!(!left.store_launcher());
        assert_eq!(
            super::left(proc.path(), 10, Some("Launcher.exe")),
            Left::Game
        );
        let other = procfs(&[
            (10, 1, b"/usr/bin/myhost\0"),
            (11, 10, b"C:\\Games\\Other\\Launcher.exe\0"),
        ]);
        assert_eq!(super::left(other.path(), 10, Some("Game.exe")), Left::Other);
        for _ in 0..120 {
            assert!(!left.over());
            tokio::time::advance(Duration::from_secs(1)).await;
        }
    }
}
