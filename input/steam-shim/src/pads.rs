//! MyInput's virtual pads as the game sees them: found in sysfs by name, seated by the
//! host's seat file, read from evdev on a thread each, followed through hotplug.

use crate::seats::SeatFile;
use myinput::{ControllerState, EmulatorKind};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::Read,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) const EV_SYN: u16 = 0;
pub(crate) const EV_KEY: u16 = 1;
pub(crate) const EV_ABS: u16 = 3;
pub(crate) const EV_MSC: u16 = 4;
const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
const MSC_TIMESTAMP: u16 = 5;

/// A pad's handle for the life of the process; a new pad never gets an old one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PadId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PadFamily {
    Xbox,
    Xbox360,
    DualSense,
    DualSenseEdge,
    DualShock4,
    SwitchPro,
    Generic,
}

impl From<EmulatorKind> for PadFamily {
    fn from(kind: EmulatorKind) -> Self {
        match kind {
            EmulatorKind::Dualsense => Self::DualSense,
            EmulatorKind::DualsenseEdge => Self::DualSenseEdge,
            EmulatorKind::Dualshock4 => Self::DualShock4,
            EmulatorKind::Xbox => Self::Xbox,
            EmulatorKind::Xbox360 => Self::Xbox360,
            EmulatorKind::SwitchPro => Self::SwitchPro,
            EmulatorKind::Plain => Self::Generic,
        }
    }
}

impl PadFamily {
    /// The kernel name of MyInput's pad node of each family (uhid.rs, virtual_*.rs, linux.rs).
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "MyGS Remote DualSense USB" => Self::DualSense,
            "MyGS Remote DualSense Edge USB" => Self::DualSenseEdge,
            "MyGS Remote DualShock 4 USB" => Self::DualShock4,
            "MyGS Remote Nintendo Switch Pro Controller" => Self::SwitchPro,
            "MyGS Remote Xbox Controller" => Self::Xbox,
            "MyGS Remote X-Box 360 pad" => Self::Xbox360,
            "MyGS Remote Gamepad" => Self::Generic,
            _ => return None,
        })
    }
    /// hid_playstation and hid-nintendo name the west and north buttons by position
    /// (BTN_WEST, BTN_NORTH).
    fn positional_face(self) -> bool {
        matches!(
            self,
            Self::DualSense | Self::DualSenseEdge | Self::DualShock4 | Self::SwitchPro
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pad {
    pub id: PadId,
    pub slot: u8,
    pub family: PadFamily,
    pub event: PathBuf,
    pub motion: Option<PathBuf>,
    pub hidraw: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadEvent {
    Connected(PadId),
    Disconnected(PadId),
}

/// One `MyGS Remote` input device in sysfs.
struct Found {
    /// The input device's sysfs directory: unique while it exists.
    key: PathBuf,
    event: PathBuf,
    number: u32,
    name: String,
    phys: String,
    hidraw: Option<PathBuf>,
}

fn read_line(path: &Path) -> String {
    fs::read_to_string(path)
        .map(|s| s.trim_end_matches('\n').to_owned())
        .unwrap_or_default()
}

fn discover(root: &Path) -> Vec<Found> {
    let Ok(entries) = fs::read_dir(root.join("sys/class/input")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            let number = file.strip_prefix("event")?.parse().ok()?;
            let device = entry.path().join("device");
            let name = read_line(&device.join("name"));
            if !name.starts_with("MyGS Remote") {
                return None;
            }
            let hidraw = fs::read_dir(device.join("device/hidraw"))
                .ok()
                .and_then(|mut d| d.find_map(|e| e.ok()))
                .map(|e| root.join("dev").join(e.file_name()));
            Some(Found {
                key: fs::canonicalize(&device).unwrap_or(device.clone()),
                event: root.join("dev/input").join(&file),
                number,
                phys: read_line(&device.join("phys")),
                name,
                hidraw,
            })
        })
        .collect()
}

/// MyInput's creation counter as its names carry it: `mygs-xb{n}-` in decimal, or the
/// first two hex digits of the session in `mygs-ds-`, `mygs-ds4-`, `mygs-sw-`
/// (`virtual_dualsense::emulator_identity`), or a raw relay's `mygs-dsr{n}-`.
fn creation_index(phys: &str) -> Option<u32> {
    let rest = phys.strip_prefix("mygs-")?;
    for prefix in ["xb", "dsr"] {
        if let Some(n) = rest.strip_prefix(prefix).and_then(|r| r.split('-').next())
            && let Ok(n) = n.parse()
        {
            return Some(n);
        }
    }
    let session = ["ds-", "ds4-", "sw-"]
        .iter()
        .find_map(|p| rest.strip_prefix(p))?;
    u32::from_str_radix(session.get(..2)?, 16).ok()
}

pub(crate) struct Live {
    pub(crate) pad: Pad,
    key: PathBuf,
    reader: Reader,
    pub(crate) output: crate::feedback::Output,
}

pub struct Pads {
    root: PathBuf,
    seats: Option<SeatFile>,
    seat_path: Option<PathBuf>,
    live: Vec<Live>,
    next: u64,
    /// inotify on `/dev/input` and the seat file's folder; None rescans once a second.
    watch: Option<OwnedFd>,
    /// The seat file's folder is watched too.
    seats_watched: bool,
    /// When a poll without a full watch next retries the seat watch and rescans.
    next_check: Instant,
}

/// How often a poll without a full watch retries it and rescans: never once per frame.
const UNWATCHED_INTERVAL: Duration = Duration::from_secs(1);

static WATCH_FAILED: AtomicBool = AtomicBool::new(false);

impl Pads {
    /// Every MyInput pad under `root` (`/` in a game), seated by `seats`.
    pub fn scan(root: &Path, seats: Option<&SeatFile>) -> Pads {
        let mut pads = Pads {
            root: root.to_owned(),
            seats: seats.cloned(),
            seat_path: None,
            live: Vec::new(),
            next: 1,
            watch: watch(&[(root.join("dev/input"), DEV_MASK)]),
            seats_watched: false,
            next_check: Instant::now() + UNWATCHED_INTERVAL,
        };
        pads.rescan();
        pads
    }

    /// Re-reads the seat file at `path` whenever it changes.
    pub fn follow_seats(&mut self, path: PathBuf) {
        // A folder that does not exist yet keeps the `/dev/input` watch; polls retry it.
        self.seats_watched = match (&self.watch, path.parent()) {
            (Some(fd), Some(dir)) => add_watch(fd, dir, SEAT_MASK),
            _ => false,
        };
        self.seats = SeatFile::read(&path);
        self.seat_path = Some(path);
        self.rescan();
    }

    /// The pads now, in no particular order.
    pub fn list(&self) -> impl Iterator<Item = &Pad> {
        self.live.iter().map(|l| &l.pad)
    }

    /// Pads that arrived or left since the last call.
    pub fn poll(&mut self) -> Vec<PadEvent> {
        self.poll_at(Instant::now())
    }

    pub(crate) fn poll_at(&mut self, now: Instant) -> Vec<PadEvent> {
        let mut changed = self.watch.as_ref().is_some_and(drain);
        let fully_watched =
            self.watch.is_some() && (self.seat_path.is_none() || self.seats_watched);
        if !fully_watched && now >= self.next_check {
            self.next_check = now + UNWATCHED_INTERVAL;
            if let (Some(fd), Some(dir)) = (
                &self.watch,
                self.seat_path.as_ref().and_then(|p| p.parent()),
            ) {
                self.seats_watched = add_watch(fd, dir, SEAT_MASK);
            }
            changed = true;
        }
        if !changed {
            return Vec::new();
        }
        if let Some(path) = &self.seat_path {
            self.seats = SeatFile::read(path);
        }
        self.rescan()
    }

    /// The pad's latest state, or None once it has left.
    pub fn state(&self, id: PadId) -> Option<ControllerState> {
        let live = self.find(id)?;
        Some(
            live.reader
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        )
    }

    pub(crate) fn find(&self, id: PadId) -> Option<&Live> {
        self.live.iter().find(|l| l.pad.id == id)
    }

    fn rescan(&mut self) -> Vec<PadEvent> {
        let found = discover(&self.root);
        let mains: Vec<(&Found, PadFamily)> = found
            .iter()
            .filter_map(|f| PadFamily::from_name(&f.name).map(|family| (f, family)))
            .collect();
        let motion_of = |main: &Found| {
            found
                .iter()
                .find(|f| {
                    !main.phys.is_empty()
                        && f.phys == main.phys
                        && [" Motion Sensors", " (IMU)"]
                            .iter()
                            .any(|s| f.name.strip_suffix(s) == Some(main.name.as_str()))
                })
                .map(|f| f.event.clone())
        };
        let mut events = Vec::new();
        self.live.retain(|l| {
            let here = mains.iter().any(|(f, _)| f.key == l.key);
            if !here {
                events.push(PadEvent::Disconnected(l.pad.id));
            }
            here
        });
        for &(found, family) in &mains {
            let motion = motion_of(found);
            if let Some(live) = self.live.iter_mut().find(|l| l.key == found.key) {
                // The kernel may add the sensor node just after the pad node.
                // Retried on every change until it opens (udev may still be setting its mode).
                if live.pad.motion.is_none()
                    && motion.is_some()
                    && let Some(reader) =
                        Reader::start(found, motion.as_deref(), family, live.reader.state.clone())
                    && reader.motion
                {
                    live.reader = reader;
                    live.pad.motion = motion;
                }
                continue;
            }
            // Not readable yet (udev still setting its mode): found again on the next change.
            let Some(reader) = Reader::start(found, motion.as_deref(), family, Arc::default())
            else {
                continue;
            };
            let id = PadId(self.next);
            self.next += 1;
            events.push(PadEvent::Connected(id));
            self.live.push(Live {
                pad: Pad {
                    id,
                    slot: 0,
                    family,
                    event: found.event.clone(),
                    motion: motion.filter(|_| reader.motion),
                    hidraw: found.hidraw.clone(),
                },
                key: found.key.clone(),
                reader,
                output: Default::default(),
            });
        }
        self.seat(&mains);
        events
    }

    /// Seated pads take their seat's slot and family; the rest take the lowest free slots
    /// in creation order, so a stale or absent seat file still gives a stable order.
    fn seat(&mut self, mains: &[(&Found, PadFamily)]) {
        let seats = self.seats.as_ref().map_or(&[][..], |s| &s.seats[..]);
        let found = |l: &Live| mains.iter().find(|(f, _)| f.key == l.key).map(|(f, _)| *f);
        let mut taken = BTreeSet::new();
        let mut rest = Vec::new();
        for (i, live) in self.live.iter_mut().enumerate() {
            let Some(f) = mains
                .iter()
                .find(|(f, _)| f.key == live.key)
                .map(|(f, _)| *f)
            else {
                continue;
            };
            match seats
                .iter()
                .find(|s| !f.phys.is_empty() && s.phys == f.phys)
            {
                Some(seat) if taken.insert(seat.slot) => {
                    live.pad.slot = seat.slot;
                    live.pad.family = seat.family;
                }
                _ => rest.push(i),
            }
        }
        rest.sort_by_key(|&i| {
            let f = found(&self.live[i]);
            (
                f.and_then(|f| creation_index(&f.phys)).unwrap_or(u32::MAX),
                f.map_or(u32::MAX, |f| f.number),
            )
        });
        let mut free = (0..=u8::MAX).filter(|s| !taken.contains(s));
        for i in rest {
            self.live[i].pad.slot = free.next().unwrap_or(u8::MAX);
        }
    }
}

const DEV_MASK: u32 =
    libc::IN_CREATE | libc::IN_DELETE | libc::IN_ATTRIB | libc::IN_MOVED_TO | libc::IN_MOVED_FROM;
const SEAT_MASK: u32 = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_CREATE | libc::IN_DELETE;

fn watch(dirs: &[(PathBuf, u32)]) -> Option<OwnedFd> {
    let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if raw < 0 {
        crate::log_once(
            &WATCH_FAILED,
            "no inotify; pads are rescanned once a second",
        );
        return None;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    for (dir, mask) in dirs {
        if !add_watch(&fd, dir, *mask) {
            return None;
        }
    }
    Some(fd)
}

fn add_watch(fd: &OwnedFd, dir: &Path, mask: u32) -> bool {
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    let ok = unsafe { libc::inotify_add_watch(fd.as_raw_fd(), c.as_ptr(), mask) } >= 0;
    if !ok {
        crate::log_once(
            &WATCH_FAILED,
            "a pad folder cannot be watched yet; pads are rescanned once a second",
        );
    }
    ok
}

/// True when anything changed since the last call.
fn drain(fd: &OwnedFd) -> bool {
    let mut changed = false;
    let mut buf = [0u8; 4096];
    loop {
        let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            return changed;
        }
        changed = true;
    }
}

/// A thread that reads a pad's evdev nodes into its latest state until the pad leaves.
struct Reader {
    state: Arc<Mutex<ControllerState>>,
    stop: Arc<AtomicBool>,
    /// The motion node opened and is read.
    motion: bool,
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

static SPAWN_FAILED: AtomicBool = AtomicBool::new(false);

fn open_event(path: &Path) -> Option<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .ok()
}

impl Reader {
    fn start(
        found: &Found,
        motion: Option<&Path>,
        family: PadFamily,
        state: Arc<Mutex<ControllerState>>,
    ) -> Option<Reader> {
        let pad = open_event(&found.event)?;
        let motion = motion.and_then(open_event);
        let has_motion = motion.is_some();
        let stop = Arc::new(AtomicBool::new(false));
        let mut decoder = Decoder::new(&pad, motion.as_ref(), family);
        {
            let mut shared = state.lock().unwrap_or_else(|e| e.into_inner());
            decoder.initial(&pad, &mut shared);
        }
        let (shared, halt) = (state.clone(), stop.clone());
        let spawned = std::thread::Builder::new()
            .name("mygs-pad".into())
            .spawn(move || read_loop(pad, motion, decoder, shared, halt));
        if spawned.is_err() {
            crate::log_once(&SPAWN_FAILED, "a pad reader thread did not start");
            return None;
        }
        Some(Reader {
            state,
            stop,
            motion: has_motion,
        })
    }
}

fn read_loop(
    pad: File,
    motion: Option<File>,
    mut decoder: Decoder,
    state: Arc<Mutex<ControllerState>>,
    stop: Arc<AtomicBool>,
) {
    let mut work = state.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // Index 0 is the pad node, 1 the motion node; None once it ends or leaves.
    let mut files = [Some(pad), motion];
    // The kernel dropped events of this node and its next SYN_REPORT has not come yet.
    let mut dropped = [false; 2];
    let mut buf = [0u8; 24 * 64];
    while !stop.load(Ordering::Relaxed) && files.iter().any(Option::is_some) {
        let mut fds: Vec<libc::pollfd> = files
            .iter()
            .map(|f| libc::pollfd {
                fd: f.as_ref().map_or(-1, |f| f.as_raw_fd()),
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 100) } <= 0 {
            continue;
        }
        for (which, pfd) in fds.iter().enumerate() {
            if pfd.revents == 0 {
                continue;
            }
            let Some(file) = files[which].as_mut() else {
                continue;
            };
            let n = match file.read(&mut buf) {
                Ok(0) => {
                    files[which] = None;
                    continue;
                }
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(_) => {
                    files[which] = None;
                    continue;
                }
            };
            let mut resync = false;
            for record in buf[..n].as_chunks::<24>().0 {
                let kind = u16::from_ne_bytes([record[16], record[17]]);
                let code = u16::from_ne_bytes([record[18], record[19]]);
                let value = i32::from_ne_bytes([record[20], record[21], record[22], record[23]]);
                if kind == EV_SYN && code == SYN_DROPPED {
                    dropped[which] = true;
                } else if dropped[which] {
                    resync |= kind == EV_SYN && code == SYN_REPORT;
                } else if kind == EV_SYN && code == SYN_REPORT {
                    *state.lock().unwrap_or_else(|e| e.into_inner()) = work.clone();
                } else if which == 0 {
                    decoder.pad(kind, code, value, &mut work);
                } else {
                    decoder.motion(kind, code, value, &mut work);
                }
            }
            // After the whole read: its later events are older than the state read here.
            if resync {
                dropped[which] = false;
                if which == 0 {
                    decoder.resync(file, &mut work);
                    *state.lock().unwrap_or_else(|e| e.into_inner()) = work.clone();
                }
            }
        }
    }
}

/// `struct input_absinfo`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

const fn ior(nr: u64, size: u64) -> u64 {
    (2 << 30) | (size << 16) | ((b'E' as u64) << 8) | nr
}

fn abs_info(file: &File, axis: u16) -> Option<AbsInfo> {
    let mut info = AbsInfo::default();
    let request = ior(0x40 + u64::from(axis), size_of::<AbsInfo>() as u64);
    let ok = unsafe { libc::ioctl(file.as_raw_fd(), request as _, &mut info) } >= 0;
    ok.then_some(info)
}

/// Canonical button bits (myinput `lib.rs`) to evdev key codes, in myinput linux.rs's
/// `PAD_KEYS` order.
const PAD_KEYS: [u16; 20] = [
    304, 305, 307, 308, 310, 311, 314, 315, 316, 317, 318, 312, 313, 306, 309, 319, 704, 705, 706,
    707,
];
const STICKS: [u16; 4] = [0, 1, 3, 4];
const TRIGGERS: [u16; 2] = [2, 5];
const GRAVITY: f32 = 9.80665;

struct Decoder {
    keys: [u16; 20],
    /// min and max of ABS_X..ABS_RZ on the pad node.
    ranges: [(i32, i32); 6],
    /// The left and right trigger have no axis on the pad node, only a key (Switch Pro).
    digital_triggers: [bool; 2],
    /// Units per g (ABS_X..Z) and per degree per second (ABS_RX..RZ) on the motion node.
    resolution: [f32; 6],
    gyro: [f32; 3],
    accel: [f32; 3],
}

impl Decoder {
    fn new(pad: &File, motion: Option<&File>, family: PadFamily) -> Self {
        let mut keys = PAD_KEYS;
        if family.positional_face() {
            keys.swap(2, 3);
        }
        // Fallbacks are MyInput's uinput ranges and hid_playstation's resolutions.
        let mut ranges = [(-32767, 32767); 6];
        for t in TRIGGERS {
            ranges[t as usize] = (0, 255);
        }
        let mut resolution = [8192., 8192., 8192., 1024., 1024., 1024.];
        for axis in 0..6u16 {
            if let Some(info) = abs_info(pad, axis).filter(|i| i.maximum > i.minimum) {
                ranges[axis as usize] = (info.minimum, info.maximum);
            }
            if let Some(info) = motion
                .and_then(|m| abs_info(m, axis))
                .filter(|i| i.resolution > 0)
            {
                resolution[axis as usize] = info.resolution as f32;
            }
        }
        // The kernel can answer for an axis the pad lacks, with an empty range.
        let digital_triggers =
            TRIGGERS.map(|t| abs_info(pad, t).is_none_or(|i| i.maximum <= i.minimum));
        Decoder {
            keys,
            ranges,
            digital_triggers,
            resolution,
            gyro: [0.; 3],
            accel: [0.; 3],
        }
    }

    /// The pad's state before its first event: held keys and axis positions.
    fn initial(&mut self, pad: &File, state: &mut ControllerState) {
        let mut bits = [0u8; 96];
        let request = ior(0x18, bits.len() as u64);
        if unsafe { libc::ioctl(pad.as_raw_fd(), request as _, bits.as_mut_ptr()) } >= 0 {
            for (i, &key) in self.keys.iter().enumerate() {
                if bits[key as usize / 8] & (1 << (key % 8)) != 0 {
                    state.buttons |= 1 << i;
                }
            }
        }
        for axis in STICKS.iter().chain(&TRIGGERS).chain(&[0x10, 0x11]) {
            if let Some(info) = abs_info(pad, *axis) {
                self.pad(EV_ABS, *axis, info.value, state);
            }
        }
        self.trigger_keys(state);
    }

    /// A trigger without an axis is fully pressed or released, as its key says.
    fn trigger_keys(&self, state: &mut ControllerState) {
        for (i, digital) in self.digital_triggers.iter().enumerate() {
            if *digital {
                state.triggers[i] = f32::from(state.buttons & (1 << (11 + i)) != 0);
            }
        }
    }

    /// The pad's real state after dropped events, which may have held a key's release.
    fn resync(&mut self, pad: &File, state: &mut ControllerState) {
        state.buttons = 0;
        self.initial(pad, state);
    }

    fn pad(&self, kind: u16, code: u16, value: i32, state: &mut ControllerState) {
        match kind {
            EV_KEY => {
                if let Some(bit) = self.keys.iter().position(|&k| k == code) {
                    if value != 0 {
                        state.buttons |= 1 << bit;
                    } else {
                        state.buttons &= !(1 << bit);
                    }
                    self.trigger_keys(state);
                }
            }
            EV_ABS => match code {
                0..=5 => {
                    let (min, max) = self.ranges[code as usize];
                    let unsigned = TRIGGERS.contains(&code);
                    let v = myinput::normalize_axis(value, min, max, unsigned);
                    match code {
                        0 => state.left_stick[0] = v,
                        1 => state.left_stick[1] = v,
                        3 => state.right_stick[0] = v,
                        4 => state.right_stick[1] = v,
                        2 => state.triggers[0] = v,
                        _ => state.triggers[1] = v,
                    }
                }
                0x10 => state.dpad[0] = value.clamp(-1, 1) as i8,
                0x11 => state.dpad[1] = value.clamp(-1, 1) as i8,
                _ => {}
            },
            _ => {}
        }
    }

    /// Sensor axes as the kernel driver reports them; acceleration in m/s², gyro in rad/s.
    fn motion(&mut self, kind: u16, code: u16, value: i32, state: &mut ControllerState) {
        match (kind, code) {
            (EV_ABS, 0..=2) => {
                self.accel[code as usize] = value as f32 / self.resolution[code as usize] * GRAVITY;
                state.acceleration = Some(self.accel);
            }
            (EV_ABS, 3..=5) => {
                let deg = value as f32 / self.resolution[code as usize];
                self.gyro[code as usize - 3] = deg.to_radians();
                state.gyro = Some(self.gyro);
            }
            (EV_MSC, MSC_TIMESTAMP) => {
                state.motion_timestamp_ns = Some(u64::from(value as u32) * 1000)
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "pads_tests.rs"]
mod tests;
