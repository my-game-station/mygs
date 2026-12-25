//! `GET /mygs/v1/host/metrics` (legacy-host-contract 1.2 and 3.7): the daemon's reply shape,
//! built from a cached host sample. A background task samples once a second, so a request never
//! waits on `/proc` or sysfs. Game values come from the worker's `metrics.subscribe` session
//! socket (reported in its management status as `game_metrics`) and fall back to the fps file
//! the emulator writes into `<runtime>/_TempData/metrics-fps.json`.
//!
//! The reply keys, units and the null/absent rules follow the Qt daemon (GPL, read for the
//! shape only; this is a fresh implementation). The NVML binding calls only the public NVML C
//! entry points through `dlopen`.
use super::{Shared, lock};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::CStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The session-socket keys this host subscribes to: the ones the reply shape can carry.
pub const GAME_KEYS: [&str; 2] = ["game_fps", "frame_time_ms"];
/// The slowest rate the host asks for (STANDARD 8.2: at least 250 ms).
pub const MIN_INTERVAL_MS: u32 = 250;

/// The game metric keys the connected clients show, folded into one `metrics.subscribe`.
///
/// A client that sent its key list contributes it. A client that never did (an older one)
/// counts as showing `GAME_KEYS`, so nothing regresses. While `/mygs/v1/host/metrics` was
/// requested in the last `IDLE`, `GAME_KEYS` are in the union too, since that reply carries
/// `game.fps`. Keys outside the adapter's catalog are dropped (logged once each).
pub struct Subscriptions {
    /// Catalog `(key, min_interval_ms)` from the adapter's `hello`.
    catalog: Vec<(String, u32)>,
    /// Per connection: `None` until the client sends its keys.
    clients: BTreeMap<usize, Option<Vec<String>>>,
    /// What was last handed to the feeds.
    sent: Option<(Vec<String>, u32)>,
    unknown: BTreeSet<String>,
    /// A plan without a catalog (an old host or worker): the default pair, unfiltered.
    unfiltered: bool,
    /// Whether any client attached yet; before that the default pair is subscribed at launch.
    attached: bool,
}

/// Distinct unknown keys remembered (and logged); more are dropped silently.
const UNKNOWN_CAP: usize = 64;

impl Subscriptions {
    pub fn new(catalog: Vec<(String, u32)>) -> Self {
        let unfiltered = catalog.is_empty();
        Self {
            catalog,
            clients: BTreeMap::new(),
            sent: None,
            unknown: BTreeSet::new(),
            unfiltered,
            attached: false,
        }
    }

    /// A client attached to the session; it shows the default pair until it says otherwise.
    pub fn connect(&mut self, connection: usize) {
        self.attached = true;
        self.clients.insert(connection, None);
    }

    pub fn set_keys(&mut self, connection: usize, keys: Vec<String>) {
        self.attached = true;
        self.clients.insert(connection, Some(keys));
    }

    pub fn disconnect(&mut self, connection: usize) {
        self.clients.remove(&connection);
    }

    /// The `(keys, interval_ms)` to send now, or `None` when it equals what was last sent.
    /// Keys are sorted so the same set always reads the same. Before anything was sent, an
    /// empty union is the state at launch and reports nothing; later an empty union is
    /// reported so the game stops sending (STANDARD 8.2).
    pub fn changed(&mut self, http_active: bool) -> Option<(Vec<String>, u32)> {
        let mut wanted: BTreeSet<&str> = BTreeSet::new();
        for keys in self.clients.values() {
            match keys {
                Some(keys) => wanted.extend(keys.iter().map(String::as_str)),
                None => wanted.extend(GAME_KEYS),
            }
        }
        if http_active || !self.attached {
            wanted.extend(GAME_KEYS);
        }
        let mut keys = Vec::new();
        let mut interval = MIN_INTERVAL_MS;
        for key in wanted {
            if self.unfiltered {
                // No catalog to check against: only the default pair is safe to ask for.
                if GAME_KEYS.contains(&key) {
                    keys.push(key.to_owned());
                }
                continue;
            }
            match self.catalog.iter().find(|(k, _)| k == key) {
                Some((_, min)) => {
                    interval = interval.max(*min);
                    keys.push(key.to_owned());
                }
                None => {
                    if self.unknown.len() < UNKNOWN_CAP && self.unknown.insert(key.to_owned()) {
                        mygs_library::log::line(
                            "host",
                            &format!(
                                "myhost host: metric key {key} is not in the adapter's catalog; not subscribing to it"
                            ),
                        );
                    }
                }
            }
        }
        let next = (keys, interval);
        if self.sent.as_ref().is_none_or(|sent| sent.0.is_empty()) && next.0.is_empty() {
            self.sent = Some(next);
            return None;
        }
        if self.sent.as_ref() == Some(&next) {
            return None;
        }
        self.sent = Some(next.clone());
        Some(next)
    }
}

/// The fps window the reply reports (`game.fps.window_s`), as the daemon's emulator file did.
const WINDOW_S: u64 = 10;
/// A game value or fps file older than this is treated as gone (the daemon used 3 s).
const STALE: Duration = Duration::from_secs(3);
const INTERVAL: Duration = Duration::from_secs(1);
/// How often the request gate is repeated to the host while wanted, and how long that call may take.
const TELL_REFRESH: Duration = Duration::from_secs(5);
const TELL_TIMEOUT: Duration = Duration::from_secs(1);
/// The sampler runs only while a request arrived within this long, so an idle host is not
/// polled (NVML in particular is initialised and shut down on every sample).
const IDLE: Duration = Duration::from_secs(10);

/// Where `/proc` and `/sys` are read from (injectable for tests).
#[derive(Clone, Debug)]
pub struct Roots {
    pub proc: PathBuf,
    pub sys: PathBuf,
}

impl Default for Roots {
    fn default() -> Self {
        Self {
            proc: "/proc".into(),
            sys: "/sys".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTimes {
    pub total: u64,
    pub idle: u64,
    pub ok: bool,
}

/// First `cpu ` line of `/proc/stat`: everything but idle and iowait is busy.
pub fn parse_proc_stat(text: &str) -> CpuTimes {
    let Some(line) = text.lines().find(|l| l.starts_with("cpu ")) else {
        return CpuTimes::default();
    };
    let mut times = CpuTimes::default();
    for (i, field) in line.split_whitespace().skip(1).enumerate() {
        let Ok(value) = field.parse::<u64>() else {
            break;
        };
        times.total += value;
        if i == 3 || i == 4 {
            times.idle += value;
        }
    }
    times.ok = times.total > 0;
    times
}

pub fn cpu_usage(before: CpuTimes, after: CpuTimes) -> Option<f64> {
    if !before.ok || !after.ok || after.total <= before.total {
        return None;
    }
    let total = (after.total - before.total) as f64;
    let idle = after.idle.saturating_sub(before.idle) as f64;
    Some((100.0 * (total - idle) / total).clamp(0.0, 100.0))
}

pub fn parse_cpu_name(text: &str) -> Option<String> {
    let line = text.lines().find(|l| l.starts_with("model name"))?;
    let name = line.split_once(':')?.1.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// `(used_mb, total_mb)` from `MemTotal` and `MemAvailable`.
pub fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let kb = |key: &str| -> Option<u64> {
        text.lines()
            .find(|l| l.starts_with(key))?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
    };
    let (total, available) = (kb("MemTotal:")?, kb("MemAvailable:")?);
    (total >= available).then(|| ((total - available) / 1024, total / 1024))
}

/// One temperature sensor: its label (or chip name) and milli-degrees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Temp {
    pub label: String,
    pub milli: i64,
}

fn read_trim(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
}

fn sorted_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

/// Every `temp*_input` under `<sys>/class/hwmon/*`, falling back to thermal zones.
pub fn read_temps(sys: &Path) -> Vec<Temp> {
    let mut out = Vec::new();
    let hwmon = sys.join("class/hwmon");
    for chip in sorted_names(&hwmon) {
        let dir = hwmon.join(&chip);
        let chip_name = read_trim(&dir.join("name")).unwrap_or_default();
        for file in sorted_names(&dir) {
            let Some(index) = file
                .strip_prefix("temp")
                .and_then(|r| r.strip_suffix("_input"))
            else {
                continue;
            };
            let Some(milli) = read_trim(&dir.join(&file)).and_then(|v| v.parse::<i64>().ok())
            else {
                continue;
            };
            // k10temp labels Tctl/Tdie and coretemp "Package id 0"; an unlabeled sensor takes the chip name.
            let label = read_trim(&dir.join(format!("temp{index}_label")))
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| chip_name.clone());
            out.push(Temp { label, milli });
        }
    }
    if out.is_empty() {
        let thermal = sys.join("class/thermal");
        for zone in sorted_names(&thermal)
            .into_iter()
            .filter(|z| z.starts_with("thermal_zone"))
        {
            let dir = thermal.join(zone);
            if let Some(milli) = read_trim(&dir.join("temp")).and_then(|v| v.parse::<i64>().ok()) {
                out.push(Temp {
                    label: read_trim(&dir.join("type")).unwrap_or_default(),
                    milli,
                });
            }
        }
    }
    out
}

/// Tctl/Tdie, then "Package...", then the first sensor.
pub fn pick_cpu_temp(temps: &[Temp]) -> Option<f64> {
    let find = |f: &dyn Fn(&str) -> bool| {
        temps
            .iter()
            .find(|t| f(&t.label))
            .map(|t| t.milli as f64 / 1000.0)
    };
    find(&|n| n.eq_ignore_ascii_case("Tctl") || n.eq_ignore_ascii_case("Tdie"))
        .or_else(|| {
            find(&|n| {
                n.as_bytes()
                    .get(..7)
                    .is_some_and(|p| p.eq_ignore_ascii_case(b"Package"))
            })
        })
        .or_else(|| temps.first().map(|t| t.milli as f64 / 1000.0))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gpu {
    pub name: Option<String>,
    pub usage_pct: Option<f64>,
    pub temp_c: Option<f64>,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
}

/// The amdgpu-style card under `<sys>/class/drm` that exposes `gpu_busy_percent`: the one at PCI
/// `slot` (the card the host chose for games, `devices::choose`) when given, else the first.
pub fn read_amdgpu(sys: &Path, slot: Option<&str>) -> Option<Gpu> {
    let drm = sys.join("class/drm");
    for card in sorted_names(&drm)
        .into_iter()
        .filter(|c| c.starts_with("card") && c[4..].bytes().all(|b| b.is_ascii_digit()))
    {
        let dev = drm.join(&card).join("device");
        if let Some(slot) = slot {
            let here = read_trim(&dev.join("uevent")).and_then(|e| {
                e.lines()
                    .find_map(|l| l.strip_prefix("PCI_SLOT_NAME="))
                    .map(str::to_lowercase)
            });
            if here.as_deref() != Some(slot) {
                continue;
            }
        }
        let Some(usage) =
            read_trim(&dev.join("gpu_busy_percent")).and_then(|v| v.parse::<f64>().ok())
        else {
            continue;
        };
        let mb = |file: &str| {
            read_trim(&dev.join(file))
                .and_then(|v| v.parse::<u64>().ok())
                .map(|b| b / (1024 * 1024))
        };
        let temp_c = sorted_names(&dev.join("hwmon"))
            .into_iter()
            .find_map(|h| {
                read_trim(&dev.join("hwmon").join(h).join("temp1_input"))
                    .and_then(|v| v.parse::<f64>().ok())
            })
            .map(|m| m / 1000.0);
        return Some(Gpu {
            name: read_trim(&dev.join("product_name")).filter(|n| !n.is_empty()),
            usage_pct: Some(usage),
            temp_c,
            vram_used_mb: mb("mem_info_vram_used"),
            vram_total_mb: mb("mem_info_vram_total"),
        });
    }
    None
}

/// NVML through `dlopen` (the library is optional); `None` when it is absent or fails. It is
/// initialised once and kept loaded.
fn read_nvml() -> Option<Gpu> {
    #[repr(C)]
    struct Memory {
        total: u64,
        free: u64,
        used: u64,
    }
    #[repr(C)]
    struct Rates {
        gpu: u32,
        memory: u32,
    }
    // Loaded and initialised once for the life of the host: each nvmlInit/nvmlShutdown cycle
    // leaves an eventfd open in the driver library, which exhausted the descriptor limit.
    static NVML: std::sync::OnceLock<Option<(usize, usize)>> = std::sync::OnceLock::new();
    unsafe {
        let (lib, device) = (*NVML.get_or_init(|| {
            let lib = libc::dlopen(
                c"libnvidia-ml.so.1".as_ptr(),
                libc::RTLD_NOW | libc::RTLD_LOCAL,
            );
            if lib.is_null() {
                return None;
            }
            let init = libc::dlsym(lib, c"nvmlInit_v2".as_ptr());
            let handle = libc::dlsym(lib, c"nvmlDeviceGetHandleByIndex_v2".as_ptr());
            if init.is_null() || handle.is_null() {
                return None;
            }
            let init: extern "C" fn() -> i32 = std::mem::transmute(init);
            let handle: extern "C" fn(u32, *mut *mut libc::c_void) -> i32 =
                std::mem::transmute(handle);
            let mut device = std::ptr::null_mut();
            (init() == 0 && handle(0, &mut device) == 0 && !device.is_null())
                .then_some((lib as usize, device as usize))
        }))?;
        let (lib, device) = (lib as *mut libc::c_void, device as *mut libc::c_void);
        let sym = |n: &CStr| libc::dlsym(lib, n.as_ptr());
        {
            let mut g = Gpu::default();
            let s = sym(c"nvmlDeviceGetName");
            if !s.is_null() {
                let f: extern "C" fn(*mut libc::c_void, *mut libc::c_char, u32) -> i32 =
                    std::mem::transmute(s);
                let mut buf = [0 as libc::c_char; 96];
                if f(device, buf.as_mut_ptr(), buf.len() as u32) == 0 {
                    g.name = Some(CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned());
                }
            }
            let s = sym(c"nvmlDeviceGetUtilizationRates");
            if !s.is_null() {
                let f: extern "C" fn(*mut libc::c_void, *mut Rates) -> i32 = std::mem::transmute(s);
                let mut r = Rates { gpu: 0, memory: 0 };
                if f(device, &mut r) == 0 {
                    g.usage_pct = Some(r.gpu as f64);
                }
            }
            let s = sym(c"nvmlDeviceGetMemoryInfo");
            if !s.is_null() {
                let f: extern "C" fn(*mut libc::c_void, *mut Memory) -> i32 =
                    std::mem::transmute(s);
                let mut m = Memory {
                    total: 0,
                    free: 0,
                    used: 0,
                };
                if f(device, &mut m) == 0 {
                    g.vram_used_mb = Some(m.used / (1024 * 1024));
                    g.vram_total_mb = Some(m.total / (1024 * 1024));
                }
            }
            let s = sym(c"nvmlDeviceGetTemperature");
            if !s.is_null() {
                let f: extern "C" fn(*mut libc::c_void, i32, *mut u32) -> i32 =
                    std::mem::transmute(s);
                let mut c = 0u32;
                if f(device, 0, &mut c) == 0 {
                    g.temp_c = Some(c as f64);
                }
            }
            Some(g)
        }
    }
}

/// One reading of the host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostSample {
    pub cpu_name: Option<String>,
    pub cpu_usage: Option<f64>,
    pub cpu_temp: Option<f64>,
    pub ram: Option<(u64, u64)>,
    pub gpu: Option<Gpu>,
}

/// The card the host chose for games, by PCI slot, on a host with more than one GPU.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub slot: String,
    pub nvidia: bool,
}

/// The chosen card from the host's GPUs and its Graphics adapter preference, as for a launch
/// (`supervise::configuration`). None on a single-GPU host.
fn chosen_card(prefs: &Path) -> Option<Card> {
    let adapter = super::prefs::Preferences::read(prefs)
        .map(|p| p.adapter)
        .unwrap_or_default();
    let gpus = super::devices::gpus(&super::devices::Roots::system());
    super::devices::choose(&gpus, &adapter).map(|g| Card {
        slot: g.slot.clone(),
        nvidia: g.is_nvidia(),
    })
}

/// Keeps the previous `/proc/stat` reading for the usage delta.
pub struct Sampler {
    roots: Roots,
    prev: CpuTimes,
    nvml: bool,
    /// The card to report; None reads NVML, else the first amdgpu card, as before.
    pub card: Option<Card>,
    /// `/proc/cpuinfo` is read once; the model name does not change.
    cpu_name: Option<String>,
}

impl Sampler {
    pub fn new(roots: Roots, nvml: bool) -> Self {
        Self {
            roots,
            prev: CpuTimes::default(),
            nvml,
            card: None,
            cpu_name: None,
        }
    }

    pub fn sample(&mut self) -> HostSample {
        let read = |p: &str| std::fs::read_to_string(self.roots.proc.join(p)).unwrap_or_default();
        let now = parse_proc_stat(&read("stat"));
        let cpu_usage = cpu_usage(self.prev, now);
        self.prev = now;
        if self.cpu_name.is_none() {
            self.cpu_name = parse_cpu_name(&read("cpuinfo"));
        }
        HostSample {
            cpu_name: self.cpu_name.clone(),
            cpu_usage,
            cpu_temp: pick_cpu_temp(&read_temps(&self.roots.sys)),
            ram: parse_meminfo(&read("meminfo")),
            gpu: match &self.card {
                // A chosen AMD card on a host that also has NVIDIA: NVML would report the other card.
                Some(card) if !card.nvidia => read_amdgpu(&self.roots.sys, Some(&card.slot)),
                card => self.nvml.then(read_nvml).flatten().or_else(|| {
                    read_amdgpu(&self.roots.sys, card.as_ref().map(|c| c.slot.as_str()))
                }),
            },
        }
    }
}

/// `game.fps` and `game.frame_time_ms`.
#[derive(Clone, Debug, PartialEq)]
pub struct GameFps {
    pub current: f64,
    pub avg: f64,
    pub min: f64,
    pub max: f64,
    pub window_s: u64,
    pub frame_ms: Option<f64>,
}

/// The emulator's fps file: `{ts, current, avg, min, max, frame_ms, window_s}`. Stale (older
/// than 3 s) or without `current` (no frames yet) means no data.
pub fn parse_fps_file(text: &str, now_s: i64) -> Option<GameFps> {
    let v: Value = serde_json::from_str(text).ok()?;
    let ts = v.get("ts")?.as_f64()?;
    if now_s as f64 - ts > STALE.as_secs() as f64 {
        return None;
    }
    let num = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    v.get("current")?;
    let frame_ms = Some(num("frame_ms")).filter(|f| *f > 0.0);
    Some(GameFps {
        current: num("current"),
        avg: num("avg"),
        min: num("min"),
        max: num("max"),
        window_s: num("window_s") as u64,
        frame_ms,
    })
}

/// Rolling window over `game_fps` values from `metrics.subscribe`.
#[derive(Default)]
pub struct FpsWindow {
    samples: VecDeque<(Instant, f64)>,
    frame_ms: Option<(Instant, f64)>,
    /// Sequence number of the last feed message taken in.
    seq: Option<u64>,
}

impl FpsWindow {
    /// Take in the feed's values only when `seq` moved: a feed that stopped sending keeps
    /// returning its last map, and that must age out.
    pub fn push_seq(&mut self, now: Instant, seq: u64, values: &Map<String, Value>) {
        if self.seq != Some(seq) {
            self.seq = Some(seq);
            self.push(now, values);
        }
    }

    pub fn push(&mut self, now: Instant, values: &Map<String, Value>) {
        if let Some(fps) = values.get("game_fps").and_then(Value::as_f64) {
            // One sample per call (per sampler tick, 1 Hz), not per feed message.
            self.samples.push_back((now, fps));
        }
        if let Some(ms) = values.get("frame_time_ms").and_then(Value::as_f64) {
            self.frame_ms = Some((now, ms));
        }
        while self
            .samples
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > Duration::from_secs(WINDOW_S))
        {
            self.samples.pop_front();
        }
    }

    pub fn clear(&mut self) {
        self.samples.clear();
        self.frame_ms = None;
        self.seq = None;
    }

    pub fn read(&self, now: Instant) -> Option<GameFps> {
        let (last_at, current) = *self.samples.back()?;
        if now.duration_since(last_at) > STALE {
            return None;
        }
        let n = self.samples.len() as f64;
        let avg = self.samples.iter().map(|(_, f)| f).sum::<f64>() / n;
        let min = self
            .samples
            .iter()
            .map(|(_, f)| *f)
            .fold(f64::INFINITY, f64::min);
        let max = self
            .samples
            .iter()
            .map(|(_, f)| *f)
            .fold(f64::NEG_INFINITY, f64::max);
        let frame_ms = self
            .frame_ms
            .filter(|(t, ms)| now.duration_since(*t) <= STALE && *ms > 0.0)
            .map(|(_, ms)| ms);
        Some(GameFps {
            current,
            avg,
            min,
            max,
            window_s: WINDOW_S,
            frame_ms,
        })
    }
}

/// What a request reads: the newest host sample and game fps.
#[derive(Default)]
pub struct Cache {
    host: HostSample,
    fps: Option<GameFps>,
    /// When `host` was sampled; none yet, or a sampler that died, reads as no data.
    sampled: Option<Instant>,
    /// When a request last arrived.
    requested: Option<Instant>,
}

impl Cache {
    pub fn touch(&mut self, now: Instant) {
        self.requested = Some(now);
    }

    /// Whether the sampler should run: a request arrived within `IDLE`.
    pub fn wanted(&self, now: Instant) -> bool {
        self.requested
            .is_some_and(|t| now.duration_since(t) <= IDLE)
    }

    pub fn store(&mut self, now: Instant, host: HostSample, fps: Option<GameFps>) {
        self.host = host;
        self.fps = fps;
        self.sampled = Some(now);
    }

    /// The cached reading, or nothing known when it is older than `STALE`.
    pub fn fresh(&self, now: Instant) -> (HostSample, Option<GameFps>) {
        if self.sampled.is_some_and(|t| now.duration_since(t) <= STALE) {
            (self.host.clone(), self.fps.clone())
        } else {
            (HostSample::default(), None)
        }
    }
}

/// Run a sample, turning a panic into `None` so one bad read cannot end the sampler.
pub fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok()
}

pub type SharedCache = Arc<Mutex<Cache>>;

/// The running game as the reply names it.
pub struct GameInfo {
    pub title_id: String,
    pub name: String,
}

/// The `/mygs/v1/host/metrics` body.
pub fn reply(host: &HostSample, game: Option<(GameInfo, Option<GameFps>)>, ts: u64) -> Value {
    let mut out = Map::new();
    out.insert("ts".into(), json!(ts));
    let mut cpu = Map::new();
    if let Some(n) = &host.cpu_name {
        cpu.insert("name".into(), json!(n));
    }
    if let Some(u) = host.cpu_usage {
        cpu.insert("usage_pct".into(), json!(u));
    }
    if let Some(t) = host.cpu_temp {
        cpu.insert("temp_c".into(), json!(t));
    }
    if !cpu.is_empty() {
        out.insert("cpu".into(), Value::Object(cpu));
    }
    if let Some((used, total)) = host.ram {
        out.insert("ram".into(), json!({"used_mb": used, "total_mb": total}));
    }
    if let Some(g) = &host.gpu {
        let mut gpu = Map::new();
        for (k, v) in [
            ("name", g.name.as_ref().map(|n| json!(n))),
            ("usage_pct", g.usage_pct.map(|v| json!(v))),
            ("temp_c", g.temp_c.map(|v| json!(v))),
            ("vram_used_mb", g.vram_used_mb.map(|v| json!(v))),
            ("vram_total_mb", g.vram_total_mb.map(|v| json!(v))),
        ] {
            if let Some(v) = v {
                gpu.insert(k.into(), v);
            }
        }
        out.insert("gpu".into(), Value::Object(gpu));
    }
    if let Some((info, fps)) = game {
        let mut game = Map::new();
        game.insert("title_id".into(), json!(info.title_id));
        game.insert("name".into(), json!(info.name));
        game.insert("running".into(), json!(true));
        if let Some(f) = fps {
            game.insert("fps".into(), json!({"current": f.current, "avg": f.avg, "min": f.min, "max": f.max, "window_s": f.window_s}));
            if let Some(ms) = f.frame_ms {
                game.insert("frame_time_ms".into(), json!(ms));
            }
        }
        out.insert("game".into(), Value::Object(game));
    }
    Value::Object(out)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The fps file of the running native game: the active reservation's runtime directory, else
/// the one the worker reports.
fn fps_file(shared: &Shared, native: &Value) -> Option<PathBuf> {
    let dir = lock(&shared.admission)
        .active_runtime_directory()
        .map(Path::to_path_buf)
        .or_else(|| {
            native["runtime"]["runtime_directory"]
                .as_str()
                .map(PathBuf::from)
        })?;
    Some(dir.join("_TempData/metrics-fps.json"))
}

/// Sample the host once a second until aborted. Blocking reads run on the blocking pool.
pub async fn run(shared: Arc<Shared>) {
    let mut sampler = Some(Sampler::new(Roots::default(), true));
    let mut window = FpsWindow::default();
    let mut warned = false;
    // What the host was last told about the 10 s request gate.
    let mut told = false;
    let mut last_told: Option<Instant> = None;
    let mut tick = tokio::time::interval(INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let wanted = lock(&shared.metrics).wanted(Instant::now());
        if wanted || told {
            // Sent on a change and refreshed slowly, so a restarted host learns it too; the
            // closing edge is retried until it lands. A short timeout keeps a stalled host
            // from holding up the sample tick.
            if wanted != told || (wanted && last_told.is_none_or(|t| t.elapsed() >= TELL_REFRESH)) {
                let request = json!({"op": "metrics-http", "active": wanted});
                if super::supervise::management(
                    &shared.paths.management,
                    &request,
                    TELL_TIMEOUT.min(shared.options.timing.management_timeout),
                )
                .await
                .is_ok()
                {
                    told = wanted;
                }
                last_told = Some(Instant::now());
            }
        }
        if !wanted {
            continue;
        }
        let Some(mut s) = sampler.take() else { return };
        let view = shared.hosting.view();
        let local_game = {
            let shared = shared.clone();
            super::blocking(move || shared.run_state().game.is_some()).await
        };
        let running = local_game || view.stream_game_running();
        let file = if running {
            fps_file(&shared, &view.native)
        } else {
            None
        };
        let adapter = view.native["game_metrics"]
            .as_object()
            .filter(|m| !m.is_empty())
            .cloned();
        if let (Some(values), Some(seq)) = (&adapter, view.native["game_metrics_seq"].as_u64()) {
            window.push_seq(Instant::now(), seq, values);
        } else if adapter.is_none() && !running {
            window.clear();
        }
        let from_adapter = window.read(Instant::now());
        let prefs = shared.prefs_path();
        let done = super::blocking(move || {
            s.card = chosen_card(&prefs);
            let host = guarded(|| s.sample());
            let fps = from_adapter.or_else(|| {
                file.and_then(|f| std::fs::read_to_string(f).ok())
                    .and_then(|t| parse_fps_file(&t, now_secs() as i64))
            });
            (s, host, fps)
        })
        .await;
        let (s, host, fps) = done;
        sampler = Some(s);
        match host {
            Some(host) => {
                lock(&shared.metrics).store(Instant::now(), host, if running { fps } else { None })
            }
            // The cache stops being refreshed, so requests see no data once it goes stale.
            None if !warned => {
                warned = true;
                mygs_library::log::line(
                    "host",
                    "myhost host: a metrics sample panicked; skipping samples that fail",
                );
            }
            None => {}
        }
    }
}

/// Answer the route from the cache.
pub async fn handle(shared: &Arc<Shared>) -> Value {
    let (host, fps) = {
        let now = Instant::now();
        let mut cache = lock(&shared.metrics);
        cache.touch(now);
        cache.fresh(now)
    };
    let run = {
        let shared = shared.clone();
        super::blocking(move || shared.run_state()).await
    };
    let game = match run.game {
        Some(id) => shared
            .library
            .metrics_game(&id)
            .await
            .map(|(title_id, name)| (GameInfo { title_id, name }, fps)),
        None => None,
    };
    reply(&host, game, now_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const STAT: &str = "cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1 2 3 4 5 6 7 8 9 10\nintr 1\n";
    const MEMINFO: &str = "MemTotal:       16384000 kB\nMemFree:         1000 kB\nMemAvailable:    8192000 kB\nBuffers: 1 kB\n";

    fn put(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    #[test]
    fn proc_stat_and_usage() {
        let a = parse_proc_stat(STAT);
        assert_eq!((a.total, a.idle, a.ok), (1000, 850, true));
        let b = parse_proc_stat("cpu  200 0 100 1600 100 0 0 0\n");
        // total +1000... busy delta = (2000-1700) - (1000-850) = 150 over 1000
        let usage = cpu_usage(a, b).unwrap();
        assert!((usage - 15.0).abs() < 1e-9, "{usage}");
        assert_eq!(cpu_usage(CpuTimes::default(), b), None);
        assert_eq!(cpu_usage(b, a), None);
        assert!(!parse_proc_stat("garbage").ok);
    }

    #[test]
    fn meminfo_and_cpu_name() {
        assert_eq!(parse_meminfo(MEMINFO), Some((8000, 16000)));
        assert_eq!(parse_meminfo("MemTotal: 1 kB\n"), None);
        assert_eq!(
            parse_cpu_name("processor\t: 0\nmodel name\t: Test CPU @ 3.0GHz\n"),
            Some("Test CPU @ 3.0GHz".into())
        );
        assert_eq!(parse_cpu_name("processor : 0\n"), None);
    }

    #[test]
    fn hwmon_temperatures_pick_the_cpu_sensor() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "class/hwmon/hwmon0/name", "nvme\n");
        put(d.path(), "class/hwmon/hwmon0/temp1_input", "41000\n");
        put(d.path(), "class/hwmon/hwmon1/name", "k10temp\n");
        put(d.path(), "class/hwmon/hwmon1/temp1_input", "55500\n");
        put(d.path(), "class/hwmon/hwmon1/temp1_label", "Tctl\n");
        put(d.path(), "class/hwmon/hwmon1/temp2_input", "bad\n");
        let temps = read_temps(d.path());
        assert_eq!(
            temps,
            vec![
                Temp {
                    label: "nvme".into(),
                    milli: 41000
                },
                Temp {
                    label: "Tctl".into(),
                    milli: 55500
                }
            ]
        );
        assert_eq!(pick_cpu_temp(&temps), Some(55.5));
        assert_eq!(
            pick_cpu_temp(&[
                Temp {
                    label: "Package id 0".into(),
                    milli: 60000
                },
                Temp {
                    label: "x".into(),
                    milli: 1000
                }
            ]),
            Some(60.0)
        );
        assert_eq!(
            pick_cpu_temp(&[Temp {
                label: "x".into(),
                milli: 1500
            }]),
            Some(1.5)
        );
        assert_eq!(pick_cpu_temp(&[]), None);
    }

    #[test]
    fn thermal_zone_fallback() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "class/thermal/thermal_zone0/temp", "47000\n");
        put(
            d.path(),
            "class/thermal/thermal_zone0/type",
            "x86_pkg_temp\n",
        );
        assert_eq!(
            read_temps(d.path()),
            vec![Temp {
                label: "x86_pkg_temp".into(),
                milli: 47000
            }]
        );
    }

    #[test]
    fn amdgpu_sysfs() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "class/drm/card0/device/uevent", "x\n"); // no gpu_busy_percent: skipped
        let dev = "class/drm/card1/device";
        put(d.path(), &format!("{dev}/gpu_busy_percent"), "37\n");
        put(
            d.path(),
            &format!("{dev}/mem_info_vram_used"),
            &format!("{}\n", 512u64 * 1024 * 1024),
        );
        put(
            d.path(),
            &format!("{dev}/mem_info_vram_total"),
            &format!("{}\n", 8192u64 * 1024 * 1024),
        );
        put(d.path(), &format!("{dev}/product_name"), "Test GPU\n");
        put(
            d.path(),
            &format!("{dev}/hwmon/hwmon3/temp1_input"),
            "61000\n",
        );
        assert_eq!(
            read_amdgpu(d.path(), None),
            Some(Gpu {
                name: Some("Test GPU".into()),
                usage_pct: Some(37.0),
                temp_c: Some(61.0),
                vram_used_mb: Some(512),
                vram_total_mb: Some(8192)
            })
        );
        // Two AMD cards: without a chosen card the first is read, as before; with one, its slot.
        let apu = "class/drm/card0/device";
        put(d.path(), &format!("{apu}/gpu_busy_percent"), "0\n");
        put(
            d.path(),
            &format!("{apu}/uevent"),
            "PCI_SLOT_NAME=0000:13:00.0\n",
        );
        put(
            d.path(),
            &format!("{dev}/uevent"),
            "PCI_SLOT_NAME=0000:03:00.0\n",
        );
        assert_eq!(read_amdgpu(d.path(), None).unwrap().usage_pct, Some(0.0));
        let chosen = |slot| read_amdgpu(d.path(), Some(slot)).map(|g| g.usage_pct);
        assert_eq!(chosen("0000:03:00.0"), Some(Some(37.0)));
        assert_eq!(chosen("0000:13:00.0"), Some(Some(0.0)));
        // An NVIDIA or missing slot has no amdgpu card.
        assert_eq!(chosen("0000:01:00.0"), None);
        assert_eq!(read_amdgpu(tempfile::tempdir().unwrap().path(), None), None);
    }

    #[test]
    fn sampler_reads_injected_roots_and_deltas() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "proc/stat", STAT);
        put(d.path(), "proc/meminfo", MEMINFO);
        put(d.path(), "proc/cpuinfo", "model name : Test CPU\n");
        let mut s = Sampler::new(
            Roots {
                proc: d.path().join("proc"),
                sys: d.path().join("sys"),
            },
            false,
        );
        let first = s.sample();
        assert_eq!(
            (
                first.cpu_usage,
                first.ram,
                first.cpu_name.as_deref(),
                first.gpu.as_ref()
            ),
            (None, Some((8000, 16000)), Some("Test CPU"), None)
        );
        put(d.path(), "proc/stat", "cpu  200 0 100 1600 100 0 0 0\n");
        assert!((s.sample().cpu_usage.unwrap() - 15.0).abs() < 1e-9);
    }

    #[test]
    fn fps_file_freshness() {
        let body = r#"{"ts":1000,"current":60,"avg":59.5,"min":55,"max":60,"frame_ms":16.5,"window_s":10}"#;
        let f = parse_fps_file(body, 1002).unwrap();
        assert_eq!(
            (f.current, f.avg, f.min, f.max, f.window_s, f.frame_ms),
            (60.0, 59.5, 55.0, 60.0, 10, Some(16.5))
        );
        assert_eq!(parse_fps_file(body, 1004), None, "stale");
        assert_eq!(
            parse_fps_file(r#"{"ts":1000}"#, 1000),
            None,
            "no frames yet"
        );
        assert_eq!(parse_fps_file("nope", 1000), None);
    }

    fn same_shape(a: &Value, b: &Value, at: &str) {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                assert_eq!(
                    x.keys().collect::<Vec<_>>(),
                    y.keys().collect::<Vec<_>>(),
                    "{at}"
                );
                x.iter()
                    .for_each(|(k, v)| same_shape(v, &y[k], &format!("{at}.{k}")));
            }
            _ => assert_eq!(std::mem::discriminant(a), std::mem::discriminant(b), "{at}"),
        }
    }

    #[test]
    fn full_reply_has_the_daemon_keys_and_types() {
        let golden: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/daemon-host-metrics.json"
        ))
        .unwrap();
        let host = HostSample {
            cpu_name: Some("c".into()),
            cpu_usage: Some(1.5),
            cpu_temp: Some(2.5),
            ram: Some((1, 2)),
            gpu: Some(Gpu {
                name: Some("g".into()),
                usage_pct: Some(1.0),
                temp_c: Some(1.0),
                vram_used_mb: Some(1),
                vram_total_mb: Some(2),
            }),
        };
        let fps = GameFps {
            current: 1.0,
            avg: 1.0,
            min: 1.0,
            max: 1.0,
            window_s: 10,
            frame_ms: Some(1.0),
        };
        let full = reply(
            &host,
            Some((
                GameInfo {
                    title_id: "t".into(),
                    name: "n".into(),
                },
                Some(fps),
            )),
            5,
        );
        // serde_json sorts keys, so compare as sorted key lists.
        same_shape(&full, &golden["body"], "$");
        // Nothing known: only ts, as the daemon's empty reply.
        assert_eq!(reply(&HostSample::default(), None, 5), json!({"ts": 5}));
        // A running game without fps data keeps title_id, name and running.
        let bare = reply(
            &HostSample::default(),
            Some((
                GameInfo {
                    title_id: "t".into(),
                    name: "n".into(),
                },
                None,
            )),
            5,
        );
        assert_eq!(
            bare["game"],
            json!({"title_id": "t", "name": "n", "running": true})
        );
    }

    #[test]
    fn non_ascii_hwmon_label_does_not_panic() {
        // Byte 7 falls inside the two-byte 'é': slicing there would panic.
        let t = [
            Temp {
                label: "Packagé".into(),
                milli: 1000,
            },
            Temp {
                label: "ééééé".into(),
                milli: 2000,
            },
        ];
        assert_eq!(pick_cpu_temp(&t), Some(1.0));
        assert_eq!(
            pick_cpu_temp(&[
                Temp {
                    label: "ééééé".into(),
                    milli: 2000
                },
                Temp {
                    label: "x".into(),
                    milli: 3000
                }
            ]),
            Some(2.0)
        );
    }

    #[test]
    fn a_panicking_sample_is_contained() {
        assert_eq!(guarded(|| 5), Some(5));
        assert_eq!(guarded(|| -> u8 { panic!("boom") }), None);
    }

    #[test]
    fn cache_goes_stale_and_gates_the_sampler() {
        let t0 = Instant::now();
        let mut c = Cache::default();
        assert!(!c.wanted(t0), "never requested: idle");
        assert_eq!(c.fresh(t0).0, HostSample::default());
        c.touch(t0);
        assert!(c.wanted(t0 + Duration::from_secs(9)));
        assert!(
            !c.wanted(t0 + Duration::from_secs(11)),
            "no request for 10 s: idle again"
        );
        let host = HostSample {
            ram: Some((1, 2)),
            ..Default::default()
        };
        c.store(t0, host.clone(), None);
        assert_eq!(c.fresh(t0 + Duration::from_secs(2)).0, host);
        assert_eq!(
            c.fresh(t0 + Duration::from_secs(4)).0,
            HostSample::default(),
            "a dead sampler is no data"
        );
    }

    #[test]
    fn cpu_name_is_read_once() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "proc/stat", STAT);
        put(d.path(), "proc/cpuinfo", "model name : First\n");
        let mut s = Sampler::new(
            Roots {
                proc: d.path().join("proc"),
                sys: d.path().join("sys"),
            },
            false,
        );
        assert_eq!(s.sample().cpu_name.as_deref(), Some("First"));
        put(d.path(), "proc/cpuinfo", "model name : Second\n");
        assert_eq!(s.sample().cpu_name.as_deref(), Some("First"));
    }

    #[test]
    fn adapter_fps_goes_stale_when_the_feed_stops() {
        let t0 = Instant::now();
        let mut w = FpsWindow::default();
        let mut m = Map::new();
        m.insert("game_fps".into(), json!(60.0));
        // The feed keeps returning its last map with an unchanged sequence number.
        for i in 0..6 {
            w.push_seq(t0 + Duration::from_secs(i), 1, &m);
        }
        assert!(w.read(t0 + Duration::from_secs(2)).is_some());
        assert_eq!(
            w.read(t0 + Duration::from_secs(5)),
            None,
            "no new message for over 3 s"
        );
        w.push_seq(t0 + Duration::from_secs(6), 2, &m);
        assert!(
            w.read(t0 + Duration::from_secs(6)).is_some(),
            "a new message revives it"
        );
    }

    #[test]
    fn adapter_values_build_a_window() {
        let t0 = Instant::now();
        let mut w = FpsWindow::default();
        for (i, fps) in [60.0, 30.0, 45.0].into_iter().enumerate() {
            let mut m = Map::new();
            m.insert("game_fps".into(), json!(fps));
            m.insert("frame_time_ms".into(), json!(16.0));
            w.push(t0 + Duration::from_secs(i as u64), &m);
        }
        let f = w.read(t0 + Duration::from_secs(2)).unwrap();
        assert_eq!(
            (f.current, f.avg, f.min, f.max, f.window_s, f.frame_ms),
            (45.0, 45.0, 30.0, 60.0, 10, Some(16.0))
        );
        assert_eq!(
            w.read(t0 + Duration::from_secs(9)),
            None,
            "no value for over 3 s"
        );
    }

    fn catalog() -> Vec<(String, u32)> {
        vec![
            ("game_fps".into(), 250),
            ("frame_time_ms".into(), 250),
            ("gpu_load".into(), 500),
        ]
    }
    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn union_of_client_keys_and_change_detection() {
        let mut s = Subscriptions::new(catalog());
        assert_eq!(
            s.changed(false),
            Some((keys(&["frame_time_ms", "game_fps"]), 250)),
            "default pair at launch"
        );
        s.connect(1);
        s.set_keys(1, keys(&["gpu_load"]));
        assert_eq!(
            s.changed(false),
            Some((keys(&["gpu_load"]), 500)),
            "slowest of the catalog rates"
        );
        assert_eq!(s.changed(false), None, "resent only on change");
        s.connect(2);
        s.set_keys(2, keys(&["game_fps", "gpu_load"]));
        assert_eq!(
            s.changed(false),
            Some((keys(&["game_fps", "gpu_load"]), 500))
        );
        s.set_keys(2, keys(&["gpu_load", "game_fps"]));
        assert_eq!(
            s.changed(false),
            None,
            "same set in another order is no change"
        );
        s.disconnect(2);
        assert_eq!(s.changed(false), Some((keys(&["gpu_load"]), 500)));
        s.set_keys(1, vec![]);
        assert_eq!(
            s.changed(false),
            Some((vec![], MIN_INTERVAL_MS)),
            "an empty subscribe stops the game"
        );
        assert_eq!(s.changed(false), None);
    }

    #[test]
    fn catalog_filter_drops_unknown_keys() {
        let mut s = Subscriptions::new(catalog());
        s.connect(1);
        s.set_keys(1, keys(&["game_fps", "nope"]));
        assert_eq!(s.changed(false), Some((keys(&["game_fps"]), 250)));
        assert!(s.unknown.contains("nope"));
        // An adapter without the default pair gets none of it, even for an old client.
        let mut s = Subscriptions::new(vec![("temp".into(), 1000)]);
        s.connect(1);
        assert_eq!(s.changed(true), None);
        let mut s = Subscriptions::new(catalog());
        s.connect(1);
        for i in 0..200 {
            s.set_keys(1, vec![format!("k{i}")]);
            s.changed(false);
        }
        assert_eq!(s.unknown.len(), UNKNOWN_CAP);
    }

    #[test]
    fn old_client_counts_as_the_default_pair() {
        let mut s = Subscriptions::new(catalog());
        s.connect(1);
        assert_eq!(
            s.changed(false),
            Some((keys(&["frame_time_ms", "game_fps"]), 250))
        );
        s.set_keys(1, vec![]);
        assert_eq!(s.changed(false), Some((vec![], 250)));
    }

    #[test]
    fn http_gate_adds_the_default_pair() {
        let mut s = Subscriptions::new(catalog());
        s.connect(1);
        s.set_keys(1, keys(&["gpu_load"]));
        assert_eq!(s.changed(false), Some((keys(&["gpu_load"]), 500)));
        assert_eq!(
            s.changed(true),
            Some((keys(&["frame_time_ms", "game_fps", "gpu_load"]), 500))
        );
        assert_eq!(s.changed(true), None);
        assert_eq!(
            s.changed(false),
            Some((keys(&["gpu_load"]), 500)),
            "the gate closing drops the pair"
        );
        // No client at all: the gate alone drives the subscription.
        s.disconnect(1);
        assert_eq!(
            s.changed(true),
            Some((keys(&["frame_time_ms", "game_fps"]), 250))
        );
    }

    #[test]
    fn launch_attach_and_detach() {
        let mut s = Subscriptions::new(catalog());
        assert_eq!(
            s.changed(false),
            Some((keys(&["frame_time_ms", "game_fps"]), 250)),
            "no client yet"
        );
        assert_eq!(s.changed(false), None);
        s.connect(1);
        s.set_keys(1, keys(&["gpu_load"]));
        assert_eq!(
            s.changed(false),
            Some((keys(&["gpu_load"]), 500)),
            "first attach with keys"
        );
        s.disconnect(1);
        assert_eq!(
            s.changed(false),
            Some((vec![], MIN_INTERVAL_MS)),
            "detach shrinks the union"
        );
    }

    #[test]
    fn empty_catalog_subscribes_the_default_pair_unfiltered() {
        let mut s = Subscriptions::new(Vec::new());
        assert_eq!(
            s.changed(false),
            Some((keys(&["frame_time_ms", "game_fps"]), 250))
        );
        s.connect(1);
        s.set_keys(1, keys(&["gpu_load", "game_fps"]));
        assert_eq!(
            s.changed(false),
            Some((keys(&["game_fps"]), 250)),
            "client keys outside the pair are dropped"
        );
    }
}
