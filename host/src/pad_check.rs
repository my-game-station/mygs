//! Does the game use its virtual pad? A game that ignores the kind it got
//! (Rayman Legends Retold on the virtual DualSense) never opens the pad's nodes. The host owns
//! the game's processes (the compositor and everything under it) and knows each emulator's
//! nodes (`stream_controller_devices::emulator_nodes`), so it can tell:
//!
//! - **Opened**: a process of the game holds one of the pad's nodes open.
//! - **Used**: opened, or the game set rumble or triggers on it.
//! - **Not opened**: the seat sent real (non-neutral) input for 3 s in total, the game has
//!   run for 20 s, and a complete scan found no process of the game holding any of the pad's
//!   nodes. A scan that could not read every process proves nothing.
//!
//! Evidence belongs to one device: a seat's new device (another kind, or the same kind for a
//! new pad generation) is checked anew. "Not opened" is reported once per game run, as the
//! kind that seat had; the daemon turns it into a notification (`host_daemon::pad_notice`).
//! Nothing switches by itself. Scans run off the input loop on their own
//! thread, at most once a second and only while a device on a seat now is not seen opened;
//! once no new device has come for a minute, at most once every 10 s.
use myinput::raw_family::Layout;
use myinput::{ControllerState, EmulatorKind, Feedback};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Real input a seat sends in total before its pad counts as ignored.
const ACTIVE: Duration = Duration::from_secs(3);
/// How long the game runs before its pad counts as ignored: games open pads late.
const RUN: Duration = Duration::from_secs(20);
const SCAN: Duration = Duration::from_secs(1);
/// After this long without a new device, scans slow to `SLOW_SCAN`.
const FAST_FOR: Duration = Duration::from_secs(60);
const SLOW_SCAN: Duration = Duration::from_secs(10);
/// A longer gap between ticks counts as this much input at most.
const STEP_MAX: Duration = Duration::from_millis(100);

/// One seat's device as the check sees it now (`Controllers::pad_uses`).
#[derive(Clone, Debug, PartialEq)]
pub struct SeatUse {
    pub seat: u8,
    /// The pad's generation on the seat: a new pad is a new device to check.
    pub generation: u64,
    pub kind: EmulatorKind,
    /// The last state the seat applied was not neutral.
    pub active: bool,
    /// The game set rumble or triggers on the device since the last call.
    pub fed_back: bool,
    /// The device's sysfs path, asked for only when a scan is due.
    pub device: Option<PathBuf>,
}

/// A state with any button, stick, trigger or d-pad off rest. Motion and touch are left
/// out: a pad on a table still reports motion noise.
pub fn moved(state: &ControllerState) -> bool {
    let off = |v: f32| v.abs() > 0.25;
    state.buttons != 0
        || state.dpad != [0, 0]
        || state
            .left_stick
            .iter()
            .chain(&state.right_stick)
            .any(|v| off(*v))
        || state.triggers.iter().any(|v| *v > 0.1)
}

/// `moved` for relayed USB input. The third button byte also carries a sequence
/// counter on DualShock 4.
pub fn raw_moved(layout: Layout, report: &[u8]) -> bool {
    if myinput::rawhid::validate_raw_input(report).is_err() {
        return false;
    }
    let (triggers, buttons, last_mask) = match layout {
        Layout::DualSense => (5, 8, 0x07),
        Layout::DualShock4 => (8, 5, 0x03),
    };
    report[1..5].iter().any(|v| v.abs_diff(128) > 32)
        || report[triggers..triggers + 2].iter().any(|v| *v > 25)
        || report[buttons] != 8
        || report[buttons + 1] != 0
        || report[buttons + 2] & last_mask != 0
}

/// Feedback only the game sends. Lights are left out: the kernel's DualSense driver sets the
/// light bar and player lights itself when the device appears, and a game that sets them
/// has the device's node open, which a scan sees.
pub fn from_game(feedback: &Feedback) -> bool {
    match feedback {
        Feedback::Rumble { strong, weak, .. } => *strong != 0 || *weak != 0,
        Feedback::AdaptiveTriggers { left, right } => !left.is_empty() || !right.is_empty(),
        Feedback::TriggerRumble { .. } | Feedback::HdHaptics { .. } => true,
        _ => false,
    }
}

/// One device: its seat, its pad generation and its kind.
type Key = (u8, u64, EmulatorKind);

#[derive(Default)]
struct SeatState {
    active: Duration,
    opened: bool,
    fed_back: bool,
}

/// A scan on its own thread: per device, whether a node was open; None when inconclusive.
type ScanResult = Option<Vec<(Key, bool)>>;

pub struct PadCheck {
    proc: PathBuf,
    sys: PathBuf,
    /// The compositor: the game is it and every process under it.
    game: Option<u32>,
    started: Instant,
    last_tick: Option<Instant>,
    last_scan: Option<Instant>,
    scanning: Option<mpsc::Receiver<ScanResult>>,
    seats: BTreeMap<Key, SeatState>,
    /// When the newest device first showed up (the start until one does).
    fresh: Instant,
    /// A device on a seat at the last tick is not confirmed opened.
    unopened: bool,
    unused: Option<EmulatorKind>,
    opened: BTreeSet<EmulatorKind>,
}

impl PadCheck {
    /// `proc` and `sys` are `/proc` and `/sys` (a fake tree in tests).
    pub fn new(proc: PathBuf, sys: PathBuf, game: Option<u32>, started: Instant) -> Self {
        Self {
            proc,
            sys,
            game,
            started,
            last_tick: None,
            last_scan: None,
            scanning: None,
            seats: BTreeMap::new(),
            fresh: started,
            unopened: true,
            unused: None,
            opened: BTreeSet::new(),
        }
    }

    /// A scan is due: none runs, a second has passed (10 s once no new device came for a
    /// minute), and a device on a seat is not confirmed opened.
    pub fn wants_paths(&self, now: Instant) -> bool {
        let every = if now.saturating_duration_since(self.fresh) >= FAST_FOR {
            SLOW_SCAN
        } else {
            SCAN
        };
        self.game.is_some()
            && self.scanning.is_none()
            && self
                .last_scan
                .is_none_or(|at| now.saturating_duration_since(at) >= every)
            && self.unopened
    }

    /// Never blocks: a scan's result is taken when ready, a due scan is started.
    pub fn observe(&mut self, now: Instant, seats: &[SeatUse]) {
        let step = self.last_tick.map_or(Duration::ZERO, |at| {
            now.saturating_duration_since(at).min(STEP_MAX)
        });
        self.last_tick = Some(now);
        for seat in seats {
            let key = (seat.seat, seat.generation, seat.kind);
            if !self.seats.contains_key(&key) {
                self.fresh = now;
            }
            let state = self.seats.entry(key).or_default();
            if seat.active {
                state.active += step;
            }
            state.fed_back |= seat.fed_back;
        }
        if let Some(scanning) = &self.scanning {
            match scanning.try_recv() {
                Ok(result) => {
                    self.scanning = None;
                    self.apply(now, result);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => self.scanning = None,
            }
        }
        self.unopened = seats.iter().any(|s| {
            !self
                .seats
                .get(&(s.seat, s.generation, s.kind))
                .is_some_and(|st| st.opened)
        });
        let devices: Vec<(Key, PathBuf)> = seats
            .iter()
            .filter_map(|s| {
                let key = (s.seat, s.generation, s.kind);
                let open = self.seats.get(&key).is_some_and(|st| st.opened);
                Some((key, s.device.clone().filter(|_| !open)?))
            })
            .collect();
        let Some(game) = self
            .game
            .filter(|_| !devices.is_empty() && self.scanning.is_none())
        else {
            return;
        };
        self.last_scan = Some(now);
        let (send, receive) = mpsc::sync_channel(1);
        let (proc, sys) = (self.proc.clone(), self.sys.clone());
        let spawned = std::thread::Builder::new()
            .name("mygs-pad-check".into())
            .spawn(move || {
                let _ = send.send(scan(&proc, &sys, game, &devices));
            });
        if spawned.is_ok() {
            self.scanning = Some(receive);
        }
    }

    /// A scan's result, for the devices that are still there (a gone one is stale).
    fn apply(&mut self, now: Instant, result: ScanResult) {
        let Some(result) = result else {
            return; // inconclusive
        };
        let ran = now.saturating_duration_since(self.started) >= RUN;
        for (key, open) in result {
            let Some(state) = self.seats.get_mut(&key) else {
                continue;
            };
            if open {
                state.opened = true;
                self.opened.insert(key.2);
            } else if !state.fed_back && ran && state.active >= ACTIVE && self.unused.is_none() {
                self.unused = Some(key.2);
            }
        }
    }

    /// For a test: waits for the running scan and takes its result.
    #[cfg(test)]
    fn settle(&mut self, now: Instant) {
        if let Some(scanning) = self.scanning.take()
            && let Ok(result) = scanning.recv()
        {
            self.apply(now, result);
        }
    }

    /// The kind a seat had when its pad was found ignored; once per run.
    pub fn unused(&self) -> Option<EmulatorKind> {
        self.unused
    }

    /// The kinds whose nodes a process of the game was seen holding open this run.
    pub fn opened(&self) -> &BTreeSet<EmulatorKind> {
        &self.opened
    }
}

/// Off the input loop: which of `devices` has a node a process of the game holds open.
/// None when a live process's descriptors could not be read (not dumpable, no permission):
/// the pad might be the one it holds. A device whose nodes cannot be listed is left out.
fn scan(proc: &Path, sys: &Path, game: u32, devices: &[(Key, PathBuf)]) -> ScanResult {
    let open = open_nodes(proc, game)?;
    Some(
        devices
            .iter()
            .filter_map(|(key, device)| {
                let nodes = crate::stream_controller_devices::emulator_nodes(sys, device)
                    .ok()
                    .filter(|n| !n.is_empty())?;
                let found = nodes
                    .iter()
                    .any(|(node, _)| open.contains(&format!("/dev/{node}")));
                Some((*key, found))
            })
            .collect(),
    )
}

/// What every open descriptor of the game's processes points at; None when one could not
/// be read. A process that exited meanwhile is skipped.
fn open_nodes(proc: &Path, game: u32) -> Option<HashSet<String>> {
    let mut open = HashSet::new();
    for pid in crate::game_program::try_descendants(proc, game)? {
        let fds = match std::fs::read_dir(proc.join(pid.to_string()).join("fd")) {
            Ok(fds) => fds,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        for fd in fds.flatten() {
            if let Ok(target) = std::fs::read_link(fd.path())
                && let Some(target) = target.to_str()
                && target.starts_with("/dev/")
            {
                open.insert(target.to_owned());
            }
        }
    }
    Some(open)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myinput::EmulatorKind as E;

    struct Tree {
        dir: tempfile::TempDir,
    }
    impl Tree {
        fn new() -> Self {
            let tree = Self {
                dir: tempfile::tempdir().unwrap(),
            };
            std::fs::create_dir_all(tree.proc()).unwrap();
            tree
        }
        fn proc(&self) -> PathBuf {
            self.dir.path().join("proc")
        }
        fn sys(&self) -> PathBuf {
            self.dir.path().join("sys")
        }
        fn process(&self, pid: u32, parent: u32, name: &str) {
            let dir = self.proc().join(pid.to_string());
            std::fs::create_dir_all(dir.join("fd")).unwrap();
            std::fs::write(dir.join("stat"), format!("{pid} ({name}) S {parent} 1 1 0")).unwrap();
        }
        fn open(&self, pid: u32, fd: u32, target: &str) {
            let link = self
                .proc()
                .join(pid.to_string())
                .join("fd")
                .join(fd.to_string());
            std::os::unix::fs::symlink(target, link).unwrap();
        }
        /// A uinput emulator with one event node.
        fn pad(&self, input: u32, event: u32) -> PathBuf {
            let device = self
                .sys()
                .join(format!("devices/virtual/input/input{input}"));
            let node = device.join(format!("event{event}"));
            std::fs::create_dir_all(&node).unwrap();
            std::fs::write(node.join("dev"), format!("13:{}\n", 64 + event)).unwrap();
            device
        }
        fn check(&self, start: Instant) -> PadCheck {
            PadCheck::new(self.proc(), self.sys(), Some(100), start)
        }
    }

    fn seat(kind: EmulatorKind, active: bool, device: Option<&Path>) -> SeatUse {
        SeatUse {
            seat: 0,
            generation: 1,
            kind,
            active,
            fed_back: false,
            device: device.map(Path::to_path_buf),
        }
    }

    /// Ticks every 10 ms for `secs`, the seat active or not, a scan whenever one is due.
    fn run(
        check: &mut PadCheck,
        now: &mut Instant,
        secs: u64,
        kind: EmulatorKind,
        active: bool,
        device: &Path,
    ) {
        for _ in 0..secs * 100 {
            *now += Duration::from_millis(10);
            let path = check.wants_paths(*now).then_some(device);
            check.observe(*now, &[seat(kind, active, path)]);
            check.settle(*now);
        }
    }

    #[test]
    fn a_game_that_never_opens_its_pad_is_reported_once() {
        let tree = Tree::new();
        tree.process(100, 1, "gamescope");
        tree.process(101, 100, "game (main) x");
        tree.process(200, 1, "steam");
        let pad = tree.pad(40, 7);
        // Another process outside the game holds the node: it does not count.
        tree.open(200, 5, "/dev/input/event7");
        tree.open(101, 3, "/dev/null");
        let start = Instant::now();
        let mut now = start;
        let mut check = tree.check(start);
        // Active input for 25 s: reported after the game ran 20 s.
        run(&mut check, &mut now, 19, E::Dualsense, true, &pad);
        assert_eq!(check.unused(), None, "the game has not run 20 s yet");
        run(&mut check, &mut now, 2, E::Dualsense, true, &pad);
        assert_eq!(check.unused(), Some(E::Dualsense));
        assert!(check.opened().is_empty());
        // Another kind on the seat later is not reported again this run.
        run(&mut check, &mut now, 5, E::Xbox, true, &pad);
        assert_eq!(check.unused(), Some(E::Dualsense));
    }

    #[test]
    fn neutral_input_does_not_count() {
        let tree = Tree::new();
        tree.process(100, 1, "gamescope");
        let pad = tree.pad(40, 7);
        let start = Instant::now();
        let mut now = start;
        let mut check = tree.check(start);
        run(&mut check, &mut now, 30, E::Xbox, false, &pad);
        assert_eq!(check.unused(), None);
        assert!(!moved(&ControllerState {
            left_stick: [0.1, -0.1],
            gyro: Some([1.0, 2.0, 3.0]),
            ..Default::default()
        }));
        assert!(moved(&ControllerState {
            buttons: 1,
            ..Default::default()
        }));
        assert!(moved(&ControllerState {
            dpad: [0, 1],
            ..Default::default()
        }));
    }

    #[test]
    fn an_open_node_or_rumble_marks_the_pad_used() {
        let tree = Tree::new();
        tree.process(100, 1, "gamescope");
        tree.process(101, 100, "wine");
        tree.process(102, 101, "game.exe");
        let pad = tree.pad(40, 7);
        tree.open(102, 9, "/dev/input/event7");
        let start = Instant::now();
        let mut now = start;
        let mut check = tree.check(start);
        run(&mut check, &mut now, 25, E::Xbox360, true, &pad);
        assert_eq!(check.unused(), None);
        assert_eq!(
            check.opened().iter().copied().collect::<Vec<_>>(),
            [E::Xbox360]
        );
        assert!(
            !check.wants_paths(now),
            "a confirmed device stops the scans"
        );

        // Rumble alone keeps the pad from being reported, but is not an open node.
        let tree = Tree::new();
        tree.process(100, 1, "gamescope");
        let pad = tree.pad(41, 8);
        let mut check = tree.check(start);
        let mut now = start;
        check.observe(
            now,
            &[SeatUse {
                fed_back: true,
                ..seat(E::Xbox, false, None)
            }],
        );
        run(&mut check, &mut now, 25, E::Xbox, true, &pad);
        assert_eq!(check.unused(), None);
        assert!(check.opened().is_empty());
        assert!(from_game(&Feedback::Rumble {
            strong: 1,
            weak: 0,
            duration_ms: 10
        }));
        assert!(!from_game(&Feedback::Rumble {
            strong: 0,
            weak: 0,
            duration_ms: 10
        }));
        assert!(!from_game(&Feedback::Light { rgb: [0, 0, 255] }));
    }

    #[test]
    fn scans_run_at_most_once_a_second() {
        let tree = Tree::new();
        let start = Instant::now();
        let mut check = tree.check(start);
        assert!(check.wants_paths(start));
        check.observe(start, &[seat(E::Xbox, true, Some(&tree.pad(1, 1)))]);
        assert!(!check.wants_paths(start + SCAN), "one scan at a time");
        check.settle(start);
        assert!(!check.wants_paths(start + Duration::from_millis(500)));
        assert!(check.wants_paths(start + SCAN));
        assert!(!PadCheck::new(tree.proc(), tree.sys(), None, start).wants_paths(start));
    }

    #[test]
    fn an_unopened_pad_is_scanned_less_after_a_minute_and_a_new_one_closely_again() {
        let tree = Tree::new();
        tree.process(100, 1, "gamescope");
        tree.process(101, 100, "game");
        let pad = tree.pad(40, 7);
        let start = Instant::now();
        let mut now = start;
        let mut check = tree.check(start);
        // Ticks every 10 ms for `secs` with pad generation `generation`; returns the scans.
        let ticks = |check: &mut PadCheck, now: &mut Instant, secs: u64, generation| {
            let mut scans = 0;
            for _ in 0..secs * 100 {
                *now += Duration::from_millis(10);
                let path = check.wants_paths(*now).then_some(pad.as_path());
                check.observe(
                    *now,
                    &[SeatUse {
                        generation,
                        ..seat(E::Xbox, true, path)
                    }],
                );
                scans += usize::from(check.scanning.is_some());
                check.settle(*now);
            }
            scans
        };
        // 5 minutes: one scan a second was 300; now 60 in the first minute, then one per 10 s.
        assert_eq!(ticks(&mut check, &mut now, 300, 1), 60 + 24);
        assert_eq!(check.unused(), Some(E::Xbox));
        // A new pad on the seat, which the game opens: found within a second, then no scans,
        // although the old pad was never opened.
        tree.open(101, 3, "/dev/input/event7");
        assert_eq!(ticks(&mut check, &mut now, 1, 2), 1);
        assert_eq!(ticks(&mut check, &mut now, 60, 2), 0);
        assert!(check.opened().contains(&E::Xbox));
        assert!(!check.wants_paths(now + SLOW_SCAN));
    }

    #[test]
    fn an_unreadable_process_makes_the_scan_inconclusive() {
        let tree = Tree::new();
        tree.process(100, 1, "gamescope");
        tree.process(101, 100, "game");
        // Descriptors that cannot be listed (here not a directory, as for no permission).
        let fd = tree.proc().join("101/fd");
        std::fs::remove_dir(&fd).unwrap();
        std::fs::write(&fd, b"").unwrap();
        let pad = tree.pad(40, 7);
        let start = Instant::now();
        let mut now = start;
        let mut check = tree.check(start);
        run(&mut check, &mut now, 30, E::Dualsense, true, &pad);
        assert_eq!(check.unused(), None);
        // A game that is gone proves nothing either.
        let mut check = PadCheck::new(tree.proc(), tree.sys(), Some(999), start);
        let mut now = start;
        run(&mut check, &mut now, 30, E::Dualsense, true, &pad);
        assert_eq!(check.unused(), None);
    }

    #[test]
    fn a_new_pad_on_the_seat_starts_its_own_count() {
        let tree = Tree::new();
        tree.process(100, 1, "gamescope");
        let pad = tree.pad(40, 7);
        let start = Instant::now();
        let mut now = start + RUN;
        let mut check = tree.check(start);
        // 2 s of input on one pad, then a new pad (generation 2) of the same kind on the seat.
        for _ in 0..200 {
            now += Duration::from_millis(10);
            check.observe(now, &[seat(E::Xbox, true, None)]);
        }
        for _ in 0..200 {
            now += Duration::from_millis(10);
            let path = check.wants_paths(now).then_some(pad.clone());
            check.observe(
                now,
                &[SeatUse {
                    generation: 2,
                    ..seat(E::Xbox, true, path.as_deref())
                }],
            );
            check.settle(now);
        }
        assert_eq!(check.unused(), None, "neither pad had 3 s of input");
    }

    #[test]
    fn a_raw_report_moves_off_rest_only() {
        let rest = myinput::rawhid::neutral_input_report();
        assert!(!raw_moved(Layout::DualSense, &rest));
        let mut noisy = rest;
        noisy[1] = 140; // stick drift
        noisy[7] = 99; // sequence counter
        noisy[16..28].fill(7); // motion
        assert!(!raw_moved(Layout::DualSense, &noisy));
        for (byte, value) in [(1, 255), (5, 200), (8, 0x28), (8, 0), (9, 1), (10, 1)] {
            let mut pressed = rest;
            pressed[byte] = value;
            assert!(raw_moved(Layout::DualSense, &pressed), "byte {byte}");
        }
        assert!(!raw_moved(Layout::DualSense, &[1, 0, 0]));
    }
}
