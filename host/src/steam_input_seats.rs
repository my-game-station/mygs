//! The seat file a game's Steam shim reads (`input/steam-shim/src/seats.rs`): which virtual
//! pad, by its kernel `phys`, plays as which player. One file per game session under the
//! host's socket folder, named in the game's environment (`SEATS_ENV`) before it starts and
//! rewritten atomically whenever a seat gains or loses a device; the shim follows the file.
use anyhow::{Context, Result};
use myinput::{EmulatorKind, MAX_CONTROLLER_SLOTS};
use serde::Serialize;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The game's environment variable naming its seat file.
pub const SEATS_ENV: &str = "MYGS_STEAM_INPUT_SEATS";

/// `<runtime_dir>/<socket folder>/steam-input/<session>.json`. The launch and the controllers
/// derive it apart (local play: `local-launch` and the daemon), from the same session id.
pub fn seat_file_path(runtime_dir: &Path, session: &str) -> PathBuf {
    let folder =
        crate::host_daemon::wire::directory_name().unwrap_or(mygs_library::layout::SOCKETS);
    // Session ids are host tokens; anything else never leaves the folder.
    let name: String = session
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => c,
            _ => '_',
        })
        .collect();
    runtime_dir
        .join(folder)
        .join("steam-input")
        .join(format!("{name}.json"))
}

/// What the shim leaves beside the seat file once the game uses Steam Input
/// (`input/steam-shim/src/seats.rs`, `marker_path`): `<session>.uses-steam-input`.
pub fn marker_path(seat_file: &Path) -> PathBuf {
    seat_file.with_extension("uses-steam-input")
}

/// The seat file path for `session` in this host's runtime folder, when it has one.
pub fn session_seat_file(session: &str) -> Option<PathBuf> {
    let runtime = mygs_library::home::get().runtime.as_deref()?;
    Some(seat_file_path(runtime, session))
}

/// The game's `SEATS_ENV` entry for a launch, with the seat folder made first so the shim's
/// watch on it holds from the start. A folder that cannot be made is logged; the shim then
/// retries its watch.
pub fn launch_env(session: &str) -> Option<(String, String)> {
    let runtime = mygs_library::home::get().runtime.as_deref()?;
    Some(launch_env_in(runtime, session))
}
fn launch_env_in(runtime_dir: &Path, session: &str) -> (String, String) {
    let path = seat_file_path(runtime_dir, session);
    if let Some(dir) = path.parent()
        && let Err(error) = make_folder(dir)
    {
        mygs_library::log::line(
            "host",
            &format!("Steam Input seat folder not made: {error:#}"),
        );
    }
    (SEATS_ENV.into(), path.to_string_lossy().into_owned())
}

#[derive(Serialize)]
struct Wire<'a> {
    version: u32,
    seats: Vec<WireSeat<'a>>,
}
#[derive(Serialize)]
struct WireSeat<'a> {
    slot: u8,
    phys: &'a str,
    family: EmulatorKind,
}

/// The seat folder: 0700, links in the path refused.
fn make_folder(dir: &Path) -> Result<()> {
    mygs_runners::create_directory_no_symlinks(dir)?
        .set_permissions(std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Replaces the seat file atomically: 0600 in a 0700 folder, links in the path refused.
pub fn write_seats(path: &Path, seats: &[(u8, String, EmulatorKind)]) -> Result<()> {
    let dir = path.parent().context("seat file has no folder")?;
    let name = path.file_name().context("seat file has no name")?;
    make_folder(dir)?;
    let body = serde_json::to_vec(&Wire {
        version: 1,
        seats: seats
            .iter()
            .map(|(slot, phys, family)| WireSeat {
                slot: *slot,
                phys,
                family: *family,
            })
            .collect(),
    })?;
    let tmp = dir.join(format!(".{}.tmp", name.to_string_lossy()));
    let result = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&tmp)?;
        // A temp left by a crash keeps its old mode otherwise.
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(&body)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// The `phys` of an emulator's kernel device: a UHID device's `HID_PHYS`, a uinput device's
/// `phys`. The game's input nodes carry the same `phys`, which the shim matches.
pub fn phys_of(sysfs: &Path) -> Option<String> {
    let uevent = std::fs::read_to_string(sysfs.join("uevent")).unwrap_or_default();
    let phys = match uevent.lines().find_map(|l| l.strip_prefix("HID_PHYS=")) {
        Some(phys) => phys.to_owned(),
        None => std::fs::read_to_string(sysfs.join("phys")).ok()?,
    };
    let phys = phys.trim();
    (!phys.is_empty()).then(|| phys.to_owned())
}

/// How long a failed write waits before it is tried again with the same seats.
pub const RETRY: Duration = Duration::from_secs(2);

/// Removes what a host that stopped left in `<runtime>/<socket folder>/steam-input`: seat
/// files, their temps and Steam Input markers, only regular files in that exact folder.
/// Called at host start; a marker left then names no game, so that session's use is lost.
pub fn sweep(runtime_dir: &Path) {
    let dir = seat_file_path(runtime_dir, "x")
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = name.ends_with(".json")
            || name.ends_with(".uses-steam-input")
            || (name.starts_with('.') && name.ends_with(".tmp"));
        if ours && entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// One game's seat file: written when its seats change, removed when the session ends. One
/// writer owns a path at a time: a take-over's session owns the local game's file while the
/// local controllers stand down (`stand_down`, `resume`); a writer that does not own the
/// path neither writes nor removes it.
pub struct SeatWriter {
    path: PathBuf,
    owned: bool,
    /// What the file holds; None before the first write, so a stale file is replaced.
    written: Option<Vec<(u8, String, EmulatorKind)>>,
    /// The last write failed: tried again at this time, logged once until a write works.
    retry_at: Option<Instant>,
    /// (Learned file, game id): on drop, the shim's marker adds the game to
    /// `Learned::steam_input`. None for a writer that does not know its game (a take-over).
    learn: Option<(PathBuf, String)>,
}
impl SeatWriter {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            owned: true,
            written: None,
            retry_at: None,
            learn: None,
        }
    }
    /// At the session's end, a marker the shim left records `game` in `learned`
    /// (`controller_support::Learned::steam_input`), so the next launch presents its kind.
    pub fn learn_into(&mut self, learned: PathBuf, game: String) {
        self.learn = Some((learned, game));
    }
    /// The path is another writer's for now: no writes, and no removal on drop.
    pub fn stand_down(&mut self) {
        self.owned = false;
    }
    /// The path is this writer's again: the next `sync` rewrites it.
    pub fn resume(&mut self) {
        self.owned = true;
        self.written = None;
    }
    /// Writes `seats` (those the shim accepts) when they differ from the file, or a failed
    /// write is due again. Called often: no allocation otherwise.
    pub fn sync<'a>(
        &mut self,
        seats: impl Iterator<Item = (u8, &'a str, EmulatorKind)> + Clone,
        now: Instant,
    ) {
        if !self.owned {
            return;
        }
        let seats = seats.filter(|(slot, ..)| usize::from(*slot) < MAX_CONTROLLER_SLOTS);
        let same = self.written.as_ref().is_some_and(|written| {
            let mut fresh = seats.clone();
            written.iter().all(|(slot, phys, kind)| {
                fresh
                    .next()
                    .is_some_and(|(s, p, k)| *slot == s && phys == p && *kind == k)
            }) && fresh.next().is_none()
        });
        if same && self.retry_at.is_none_or(|at| now < at) {
            return;
        }
        let seats: Vec<_> = seats.map(|(s, p, k)| (s, p.to_owned(), k)).collect();
        match write_seats(&self.path, &seats) {
            Ok(()) => self.retry_at = None,
            Err(error) => {
                if self.retry_at.is_none() {
                    mygs_library::log::line(
                        "host",
                        &format!("Steam seat file not written: {error:#}"),
                    );
                }
                self.retry_at = Some(now + RETRY);
            }
        }
        self.written = Some(seats);
    }
}
impl Drop for SeatWriter {
    fn drop(&mut self) {
        if self.owned {
            let _ = std::fs::remove_file(&self.path);
        }
        // The marker is the game's, not the seat file owner's: the writer that knows the game.
        let Some((learned, game)) = &self.learn else {
            return;
        };
        let marker = marker_path(&self.path);
        if !std::fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file()) {
            return;
        }
        let _ = std::fs::remove_file(&marker);
        let result = crate::controller_support::update(learned, |l| {
            l.steam_input.insert(game.clone());
        });
        match result {
            Ok(()) => mygs_library::log::line("host", "game uses Steam Input: own pad family next"),
            Err(error) => {
                mygs_library::log::line("host", &format!("Steam Input use not recorded: {error:#}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `SEAT_FILE_FIXTURE` in `input/steam-shim/src/seats_tests.rs`, byte for byte.
    const SHIM_FIXTURE: &str = r#"{"version":1,"seats":[{"slot":0,"phys":"mygs-xb1-0123456789abcdef","family":"xbox"},{"slot":1,"phys":"mygs-ds-02abcdef01234567","family":"dualsense"}]}"#;

    fn fixture_seats() -> Vec<(u8, String, EmulatorKind)> {
        vec![
            (0, "mygs-xb1-0123456789abcdef".into(), EmulatorKind::Xbox),
            (
                1,
                "mygs-ds-02abcdef01234567".into(),
                EmulatorKind::Dualsense,
            ),
        ]
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn seats_env_matches_the_shim() {
        // The shim does not link the host; its name must stay this one.
        let shim = include_str!("../../input/steam-shim/src/seats.rs");
        let line = format!("pub const SEATS_ENV: &str = \"{SEATS_ENV}\";");
        assert!(shim.contains(&line), "{line}");
    }

    #[test]
    fn a_launch_makes_the_seat_folder_before_the_game_starts() {
        let runtime = tempfile::tempdir().unwrap();
        let (name, value) = launch_env_in(runtime.path(), "session-1");
        assert_eq!(name, SEATS_ENV);
        let path = PathBuf::from(value);
        assert_eq!(path, seat_file_path(runtime.path(), "session-1"));
        let dir = path.parent().unwrap();
        assert!(dir.is_dir());
        assert_eq!(mode(dir), 0o700);
        assert!(
            !path.exists(),
            "only the folder: the controllers write the file"
        );
    }

    #[test]
    fn write_is_atomic_and_private() {
        let root = tempfile::tempdir().unwrap();
        let path = seat_file_path(root.path(), "abc123");
        assert!(path.ends_with("steam-input/abc123.json"));
        write_seats(&path, &fixture_seats()).unwrap();
        write_seats(&path, &fixture_seats()[..1]).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["abc123.json"]);
    }

    #[test]
    fn seats_round_trip_with_the_shim_format() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("steam-input/s.json");
        write_seats(&path, &fixture_seats()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SHIM_FIXTURE);
    }

    #[test]
    fn a_link_in_the_path_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.path().join("steam-input")).unwrap();
        let path = root.path().join("steam-input/s.json");
        assert!(write_seats(&path, &fixture_seats()).is_err());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    #[test]
    fn a_session_id_never_leaves_the_folder() {
        let path = seat_file_path(Path::new("/run/user/1"), "../x/y");
        assert_eq!(path.file_name().unwrap(), "___x_y.json");
        assert!(path.parent().unwrap().ends_with("steam-input"));
    }

    #[test]
    fn phys_comes_from_hid_or_uinput() {
        let root = tempfile::tempdir().unwrap();
        let hid = root.path().join("hid");
        std::fs::create_dir(&hid).unwrap();
        std::fs::write(hid.join("uevent"), "DRIVER=x\nHID_PHYS=mygs-ds-1\n").unwrap();
        assert_eq!(phys_of(&hid).as_deref(), Some("mygs-ds-1"));
        let input = root.path().join("input");
        std::fs::create_dir(&input).unwrap();
        std::fs::write(input.join("uevent"), "PRODUCT=3/45e/b12/1\n").unwrap();
        std::fs::write(input.join("phys"), "\n").unwrap();
        assert_eq!(phys_of(&input), None);
        std::fs::write(input.join("phys"), "mygs-pad-2\n").unwrap();
        assert_eq!(phys_of(&input).as_deref(), Some("mygs-pad-2"));
    }

    #[test]
    fn the_writer_writes_changes_only_and_removes_the_file_at_the_end() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("steam-input/s.json");
        let seats = fixture_seats();
        fn view(s: &[(u8, String, EmulatorKind)]) -> Vec<(u8, &str, EmulatorKind)> {
            s.iter().map(|(n, p, k)| (*n, p.as_str(), *k)).collect()
        }
        let mut writer = SeatWriter::new(path.clone());
        writer.sync(view(&seats).into_iter(), Instant::now());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SHIM_FIXTURE);
        // Unchanged seats leave the file alone.
        std::fs::write(&path, "kept").unwrap();
        writer.sync(view(&seats).into_iter(), Instant::now());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept");
        writer.sync(view(&seats[1..]).into_iter(), Instant::now());
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains(r#""slot":1"#)
        );
        drop(writer);
        assert!(!path.exists());
    }

    fn one(slot: u8, phys: &str) -> Vec<(u8, &str, EmulatorKind)> {
        vec![(slot, phys, EmulatorKind::Xbox)]
    }

    #[test]
    fn a_take_over_owns_the_file_and_hands_it_back() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("steam-input/i.json");
        let read = || std::fs::read_to_string(&path).unwrap();
        let now = Instant::now();
        let mut local = SeatWriter::new(path.clone());
        local.sync(one(0, "local").into_iter(), now);
        // The take-over's session starts stood down and takes the path over.
        let mut adopted = SeatWriter::new(path.clone());
        adopted.stand_down();
        adopted.sync(one(0, "adopted").into_iter(), now);
        assert!(read().contains("local"));
        local.stand_down();
        adopted.resume();
        adopted.sync(one(0, "adopted").into_iter(), now);
        local.sync(one(1, "local").into_iter(), now);
        assert!(read().contains("adopted"));
        // Back to the window: the local controllers rewrite, the session's drop keeps it.
        adopted.stand_down();
        local.resume();
        local.sync(one(1, "local").into_iter(), now);
        drop(adopted);
        assert!(read().contains(r#""slot":1,"phys":"local""#));
        // And a stood-down local writer's drop keeps the session's file.
        let mut adopted = SeatWriter::new(path.clone());
        local.stand_down();
        adopted.sync(one(0, "adopted").into_iter(), now);
        drop(local);
        assert!(read().contains("adopted"));
        drop(adopted);
        assert!(!path.exists());
    }

    #[test]
    fn seats_past_the_shim_limit_are_left_out() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("steam-input/s.json");
        let mut writer = SeatWriter::new(path.clone());
        let last = MAX_CONTROLLER_SLOTS as u8;
        writer.sync(
            vec![
                (last - 1, "in", EmulatorKind::Xbox),
                (last, "out", EmulatorKind::Xbox),
            ]
            .into_iter(),
            Instant::now(),
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("in") && !text.contains("out"));
    }

    #[test]
    fn a_failed_write_is_retried_on_a_timer() {
        let root = tempfile::tempdir().unwrap();
        let blocker = root.path().join("steam-input");
        std::fs::write(&blocker, "not a folder").unwrap();
        let path = blocker.join("s.json");
        let mut writer = SeatWriter::new(path.clone());
        let now = Instant::now();
        writer.sync(one(0, "p").into_iter(), now);
        std::fs::remove_file(&blocker).unwrap();
        writer.sync(one(0, "p").into_iter(), now + RETRY / 2);
        assert!(!path.exists(), "not before the retry is due");
        writer.sync(one(0, "p").into_iter(), now + RETRY);
        assert!(path.exists());
    }

    #[test]
    fn a_marker_records_the_game_at_the_end() {
        let root = tempfile::tempdir().unwrap();
        let learned = root.path().join("data/controller_support.json");
        let path = root.path().join("steam-input/s.json");
        let mut writer = SeatWriter::new(path.clone());
        writer.learn_into(learned.clone(), "game".into());
        writer.sync(one(0, "p").into_iter(), Instant::now());
        // A writer without its game (a take-over) leaves the marker alone.
        let mut adopted = SeatWriter::new(path.clone());
        adopted.stand_down();
        let marker = root.path().join("steam-input/s.uses-steam-input");
        std::fs::write(&marker, "").unwrap();
        drop(adopted);
        assert!(marker.exists());
        drop(writer);
        assert!(!marker.exists() && !path.exists());
        assert!(
            crate::controller_support::read(&learned)
                .steam_input
                .contains("game")
        );

        // No marker: nothing learned.
        let mut other = SeatWriter::new(root.path().join("steam-input/t.json"));
        other.learn_into(learned.clone(), "other".into());
        drop(other);
        assert!(
            !crate::controller_support::read(&learned)
                .steam_input
                .contains("other")
        );
    }

    #[test]
    fn the_sweep_removes_only_seat_files_in_the_managed_folder() {
        let root = tempfile::tempdir().unwrap();
        let path = seat_file_path(root.path(), "old");
        write_seats(&path, &fixture_seats()).unwrap();
        let dir = path.parent().unwrap();
        std::fs::write(dir.join(".old.json.tmp"), "").unwrap();
        std::fs::write(dir.join("old.uses-steam-input"), "").unwrap();
        std::fs::write(dir.join("keep.txt"), "").unwrap();
        let beside = dir.parent().unwrap().join("other.json");
        std::fs::write(&beside, "").unwrap();
        sweep(root.path());
        let left: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["keep.txt"]);
        assert!(beside.exists());
    }
}
