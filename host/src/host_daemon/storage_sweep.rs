//! The automatic storage cleanup: this module owns WHEN a pass runs and how
//! it stops. WHAT is removed lives in the crate that owns the data; the host only calls each
//! rule in `rules`. A pass runs on its own thread at the lowest CPU priority (and in the idle
//! I/O class while it deletes, `remove_tree`), takes no host lock, and stops as soon as the
//! machine is in use again.
use super::control::{self, fail};
use super::{Shared, blocking, lock};
use crate::operations::jobs;
use mygs_library::sweep::{Stop, Swept};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Nothing runs before the host has been up this long.
const START_DELAY: Duration = Duration::from_secs(30 * 60);
/// A completed pass is not repeated before this.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// The machine must have been quiet this long without a break.
const QUIET_FOR: Duration = Duration::from_secs(10 * 60);
/// How often the machine is looked at while a pass is due.
const SAMPLE: Duration = Duration::from_secs(10);
/// How often the daemon's own state is looked at while a pass runs.
const WATCH: Duration = Duration::from_secs(1);
/// Load and battery are read every this many `WATCH` ticks.
const WATCH_SYSTEM_EVERY: u32 = 5;
/// The 1-minute load average per CPU core must be below this.
const QUIET_LOAD: f64 = 0.25;
/// Cores counted for that: the whole machine's load stays below one, so a game started
/// outside MyGS or ordinary desktop work on a machine with many cores is not "quiet".
const QUIET_CORES: usize = 4;
/// The pass thread itself adds up to one to the load average; that share is not counted
/// against the pass, or it would stop itself.
const OWN_LOAD: f64 = 1.0;
/// The 1-minute load average follows a change with this time constant.
const LOAD_AVERAGE_SECONDS: f64 = 60.0;
/// The wall clock running this far ahead of the monotonic one between two looks means the
/// machine was suspended: the quiet minutes before do not count after it wakes.
const SUSPENDED: Duration = Duration::from_secs(60);
const STATE_VERSION: u64 = 1;
/// Block sharing between environments runs at most this often.
const DEDUPE_EVERY: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub(crate) type RuleFn = dyn FnOnce(SystemTime, bool, &dyn Stop) -> Swept + Send;

/// One cleanup rule of a pass. The function gets the time, `dry` (report only, remove
/// nothing) and the stop question, and returns what it removed or would remove.
pub(crate) struct Rule {
    pub name: &'static str,
    pub run: Box<RuleFn>,
}

/// The rules of a pass, in order (`storage_rules`). A rule runs on the sweep thread, outside
/// the async runtime: it must not hold the host mutex, the admission hold or a store lock
/// while it deletes file contents.
fn rules(shared: &Arc<Shared>) -> Vec<Rule> {
    // Read once at the daemon's edge, as the storage page does; the host needs it to start.
    let home = mygs_library::home::get().home.clone().unwrap_or_default();
    super::storage_rules::rules(shared, &home)
}

/// What keeps the machine busy, from the daemon's own state and the system.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Activity {
    /// A game runs on this machine, local or streamed out, or one is starting or closing.
    pub game: bool,
    /// A stream is hosted.
    pub hosting: bool,
    /// This machine plays a stream from another host.
    pub receiving: bool,
    /// A download, tool, extension or environment job runs or is queued.
    pub job: bool,
    /// The 1-minute load average per CPU core, counting at most `QUIET_CORES`; `None` when
    /// it cannot be read.
    pub load: Option<f64>,
    pub battery: bool,
    /// The clock is not set from network time. Every age rule compares file times with
    /// the clock, so a clock that may be months ahead removes nothing.
    pub clock_unsure: bool,
}

impl Activity {
    /// A game or a stream: these also refuse a pass the owner asks for.
    fn playing(&self) -> bool {
        self.game || self.hosting || self.receiving
    }

    /// Every condition of a quiet machine holds. An unreadable load is not quiet.
    pub(crate) fn quiet(&self) -> bool {
        !self.playing()
            && !self.job
            && !self.battery
            && !self.clock_unsure
            && self.load.is_some_and(|load| load < QUIET_LOAD)
    }
}

/// Where load and power are read from, so tests use fixture files.
#[derive(Clone, Debug)]
pub(crate) struct System {
    pub loadavg: PathBuf,
    pub power: PathBuf,
    pub cores: usize,
    /// Whether the kernel's clock is synchronised.
    pub clock_synced: fn() -> bool,
}

/// What `timedatectl` shows as "System clock synchronized": the kernel's own flag, set while
/// a time service keeps the clock and cleared some hours after the last correction.
fn kernel_clock_synced() -> bool {
    // SAFETY: with no mode bits `adjtimex` only fills the zeroed struct it is given.
    unsafe {
        let mut state: libc::timex = std::mem::zeroed();
        libc::adjtimex(&mut state) >= 0 && state.status & libc::STA_UNSYNC == 0
    }
}

impl System {
    fn real() -> Self {
        Self {
            loadavg: "/proc/loadavg".into(),
            power: "/sys/class/power_supply".into(),
            cores: std::thread::available_parallelism().map_or(1, |cores| cores.get()),
            clock_synced: kernel_clock_synced,
        }
    }

    /// The 1-minute load average per core (at most `QUIET_CORES` of them), less `own` (the
    /// running pass).
    fn load(&self, own: f64) -> Option<f64> {
        let text = std::fs::read_to_string(&self.loadavg).ok()?;
        let load: f64 = text.split_whitespace().next()?.parse().ok()?;
        let cores = self.cores.clamp(1, QUIET_CORES) as f64;
        (load.is_finite() && load >= 0.0).then(|| (load - own).max(0.0) / cores)
    }

    /// A battery of this machine is discharging. Batteries of controllers and other devices
    /// (`scope` Device) do not count.
    fn on_battery(&self) -> bool {
        let Ok(supplies) = std::fs::read_dir(&self.power) else {
            return false;
        };
        supplies.flatten().any(|supply| {
            let field = |name: &str| {
                std::fs::read_to_string(supply.path().join(name))
                    .map(|text| text.trim().to_owned())
                    .unwrap_or_default()
            };
            field("type") == "Battery"
                && field("scope") != "Device"
                && field("status") == "Discharging"
        })
    }
}

/// How long the machine has been quiet without a break.
#[derive(Default)]
pub(crate) struct QuietWindow {
    since: Option<Instant>,
    /// The look before this one, on both clocks.
    last: Option<(Instant, SystemTime)>,
}

impl QuietWindow {
    /// `at` does not advance while the machine is suspended and `wall` does: a wake starts
    /// the count again, so a pass never starts just as the owner sits down.
    pub(crate) fn observe(&mut self, quiet: bool, at: Instant, wall: SystemTime) -> Duration {
        let woke = self.last.is_some_and(|(last_at, last_wall)| {
            let awake = at.saturating_duration_since(last_at);
            wall.duration_since(last_wall)
                .is_ok_and(|passed| passed > awake + SUSPENDED)
        });
        self.last = Some((at, wall));
        if !quiet {
            self.since = None;
            return Duration::ZERO;
        }
        if woke {
            self.since = None;
        }
        at.saturating_duration_since(*self.since.get_or_insert(at))
    }
}

pub(crate) struct Idle {
    /// Since the host started.
    pub uptime: Duration,
    pub now: SystemTime,
    pub last_completed: Option<SystemTime>,
    /// From `QuietWindow::observe`.
    pub quiet_for: Duration,
}

/// The one decision whether a scheduled pass may start.
pub(crate) fn idle(input: &Idle) -> bool {
    input.uptime >= START_DELAY
        && due(input.last_completed, input.now)
        && input.quiet_for >= QUIET_FOR
}

/// A last pass in the future (the clock was set back) counts as old.
fn due(last: Option<SystemTime>, now: SystemTime) -> bool {
    last.is_none_or(|last| now.duration_since(last).map_or(true, |age| age >= EVERY))
}

/// The stop question of one pass: true once any condition broke, and it stays true.
#[derive(Default)]
pub(crate) struct StopFlag(AtomicBool);

impl StopFlag {
    pub(crate) fn set(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Stop for StopFlag {
    fn stop(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Stops the pass when the future driving it is dropped (host shutdown, a closed request).
struct StopOnDrop(Arc<StopFlag>);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.set();
    }
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Report {
    pub rules: Vec<(&'static str, Swept)>,
    pub total: Swept,
}

struct Inner {
    /// `<host data>/storage-sweep.json`: `{"version":1,"completed":<unix seconds>}`, plus
    /// `"deduped":<unix seconds>` once block sharing finished.
    state: PathBuf,
    last: Mutex<Option<SystemTime>>,
    deduped: Mutex<Option<SystemTime>>,
    running: AtomicBool,
    system: System,
}

/// The last completed pass (kept across restarts) and the one-pass-at-a-time flag.
#[derive(Clone)]
pub(crate) struct Sweeper(Arc<Inner>);

impl Sweeper {
    pub(crate) fn for_host(data_home: &Path) -> Self {
        Self::open(
            mygs_library::layout::data(data_home).join("storage-sweep.json"),
            System::real(),
        )
    }

    /// A missing, damaged or newer state file reads as "never completed": the pass then
    /// waits for the start delay and the quiet window like any other.
    pub(crate) fn open(state: PathBuf, system: System) -> Self {
        let saved = jobs::read(&state).ok().flatten();
        let read = |key: &str| {
            saved.as_ref().and_then(|value| {
                (value["version"] == STATE_VERSION)
                    .then(|| value[key].as_u64())
                    .flatten()
                    .map(|seconds| UNIX_EPOCH + Duration::from_secs(seconds))
            })
        };
        let (last, deduped) = (read("completed"), read("deduped"));
        Self(Arc::new(Inner {
            state,
            last: Mutex::new(last),
            deduped: Mutex::new(deduped),
            running: AtomicBool::new(false),
            system,
        }))
    }

    pub(crate) fn last_completed(&self) -> Option<SystemTime> {
        *lock(&self.0.last)
    }

    /// Block sharing is due: never finished, a week ago, or the clock was set back.
    pub(crate) fn dedupe_due(&self, now: SystemTime) -> bool {
        lock(&self.0.deduped)
            .is_none_or(|last| !now.duration_since(last).is_ok_and(|age| age < DEDUPE_EVERY))
    }

    pub(crate) fn deduped(&self, now: SystemTime) {
        *lock(&self.0.deduped) = Some(now);
        self.save();
    }

    fn complete(&self, now: SystemTime) {
        // Kept in memory even when the file cannot be written, so this run does not repeat.
        *lock(&self.0.last) = Some(now);
        self.save();
    }

    fn save(&self) {
        let seconds = |time: SystemTime| {
            time.duration_since(UNIX_EPOCH)
                .map_or(0, |age| age.as_secs())
        };
        let mut state = json!({"version": STATE_VERSION});
        if let Some(last) = *lock(&self.0.last) {
            state["completed"] = seconds(last).into();
        }
        if let Some(deduped) = *lock(&self.0.deduped) {
            state["deduped"] = seconds(deduped).into();
        }
        if let Err(error) = jobs::persist(&self.0.state, &state) {
            mygs_library::log::line(
                "storage-sweep",
                &format!(
                    "state error={}",
                    mygs_library::log::redact(&format!("{error:#}"))
                ),
            );
        }
    }

    /// One pass on its own low-priority thread. `None` when a pass already runs. The thread
    /// records completion itself, so dropping this future loses nothing; the caller's `stop`
    /// is what ends the pass early.
    pub(crate) async fn pass(
        &self,
        rules: Vec<Rule>,
        now: SystemTime,
        dry: bool,
        stop: Arc<StopFlag>,
    ) -> Option<Report> {
        if self.0.running.swap(true, Ordering::SeqCst) {
            return None;
        }
        let (done, report) = tokio::sync::oneshot::channel();
        let sweeper = self.clone();
        let spawned = std::thread::Builder::new()
            .name("mygs-storage-sweep".into())
            .spawn(move || {
                lower_thread_priority();
                let report = run_rules(rules, now, dry, &*stop);
                if !dry && !report.total.stopped {
                    sweeper.complete(now);
                }
                let total = &report.total;
                mygs_library::log::line(
                    "storage-sweep",
                    &format!(
                        "pass dry={dry} rules={} removed={} bytes={} failed={} stopped={}",
                        report.rules.len(),
                        total.removed,
                        total.bytes,
                        total.failed,
                        total.stopped
                    ),
                );
                sweeper.0.running.store(false, Ordering::SeqCst);
                let _ = done.send(report);
            });
        if spawned.is_err() {
            self.0.running.store(false, Ordering::SeqCst);
            return None;
        }
        report.await.ok()
    }
}

/// Runs the rules in order until one is stopped. A rule that panics is logged and counted
/// as one failure; the pass goes on with the next rule.
fn run_rules(rules: Vec<Rule>, now: SystemTime, dry: bool, stop: &dyn Stop) -> Report {
    let mut report = Report::default();
    for Rule { name, run } in rules {
        if stop.stop() {
            report.total.stopped = true;
            break;
        }
        let swept = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(now, dry, stop)))
            .unwrap_or_else(|_| {
                mygs_library::log::line("storage-sweep", &format!("rule={name} error=panic"));
                Swept {
                    failed: 1,
                    ..Default::default()
                }
            });
        report.total.add(&swept);
        report.rules.push((name, swept));
        if report.total.stopped {
            break;
        }
    }
    report
}

/// Nice 19 for the calling thread only (on Linux it is per thread). The idle I/O class is
/// taken by `remove_tree` for the deletion alone: a rule writes its state and renames under
/// its owner's locks, and in the idle class that could wait behind any other disk use while
/// a launch waits for the lock.
fn lower_thread_priority() {
    // SAFETY: plain system calls with integer arguments.
    unsafe {
        let thread = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, thread, 19);
    }
}

/// The daemon's facts now. Blocking (lock probes, small file reads).
fn activity(shared: &Shared, own_load: f64) -> Activity {
    let stores = &shared.stores;
    let view = shared.hosting.view();
    let system = &shared.storage_sweep.0.system;
    Activity {
        game: control::game_owns_host(shared)
            || control::streamed_game_running(shared)
            || stores.launch_starting(),
        hosting: view.native["watched"] == true || shared.hosting.quiet.paused(),
        receiving: stores.client_playing()
            || shared.controller_join.status().state != super::controller_join::Phase::Idle,
        job: shared.extension_changing.load(Ordering::SeqCst)
            || crate::operations::active()
            || stores.jobs_pending(),
        load: system.load(own_load),
        battery: system.on_battery(),
        clock_unsure: !(system.clock_synced)(),
    }
}

/// One pass that is watched: `stop` turns true within a second of a game, stream or job
/// starting, and within a few seconds of load or battery. A dry pass removes nothing, so it
/// only stops for a game or a stream.
async fn watched_pass(shared: &Arc<Shared>, dry: bool) -> Option<Report> {
    let stop = Arc::new(StopFlag::default());
    let _stop_when_dropped = StopOnDrop(stop.clone());
    let pass = shared
        .storage_sweep
        .pass(rules(shared), SystemTime::now(), dry, stop.clone());
    tokio::pin!(pass);
    let mut tick = tokio::time::interval(WATCH);
    let mut ticks = 0u32;
    let mut system = (None, false);
    let started = Instant::now();
    loop {
        tokio::select! {
            report = &mut pass => return report,
            _ = tick.tick() => {}
        }
        let host = shared.clone();
        let own = own_load(started.elapsed());
        let mut now = blocking(move || activity(&host, own)).await;
        if ticks.is_multiple_of(WATCH_SYSTEM_EVERY) {
            system = (now.load, now.battery);
        }
        ticks = ticks.wrapping_add(1);
        (now.load, now.battery) = system;
        let broken = if dry { now.playing() } else { !now.quiet() };
        if broken || shared.shutting_down.load(Ordering::SeqCst) {
            stop.set();
        }
    }
}

/// The pass thread's share of the 1-minute load average after it ran this long: nothing at
/// first, so load that was there before the pass is not excused.
fn own_load(running: Duration) -> f64 {
    OWN_LOAD * (1.0 - (-running.as_secs_f64() / LOAD_AVERAGE_SECONDS).exp())
}

/// The scheduler: nothing for 30 minutes after start, then a pass once a day after 10
/// unbroken quiet minutes. A stopped pass waits for the next full quiet window.
pub async fn run(shared: Arc<Shared>) {
    let started = Instant::now();
    let mut window = QuietWindow::default();
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + START_DELAY, SAMPLE);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        if shared.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let now = SystemTime::now();
        let last_completed = shared.storage_sweep.last_completed();
        // Not due: the machine is not even looked at.
        if !due(last_completed, now) {
            window = QuietWindow::default();
            continue;
        }
        let host = shared.clone();
        let quiet = blocking(move || activity(&host, 0.0).quiet()).await;
        let input = Idle {
            uptime: started.elapsed(),
            now,
            last_completed,
            quiet_for: window.observe(quiet, Instant::now(), SystemTime::now()),
        };
        if idle(&input) {
            window = QuietWindow::default();
            watched_pass(&shared, false).await;
        }
    }
}

/// `storage.sweep` (local control socket only): `dry: true` reports what a pass would
/// remove, `dry: false` runs one pass now. Refused while a game or a stream is active.
pub(super) async fn handle(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let Some(dry) = request.get("dry").and_then(Value::as_bool) else {
        return fail("invalid-request");
    };
    let host = shared.clone();
    let now = blocking(move || activity(&host, 0.0)).await;
    // Nothing is removed by a clock that may be wrong.
    if now.playing() || (!dry && now.clock_unsure) {
        return fail("host-busy");
    }
    match watched_pass(shared, dry).await {
        Some(report) => reply(&report, dry),
        None => fail("sweep-running"),
    }
}

fn reply(report: &Report, dry: bool) -> Value {
    let row = |name: &str, swept: &Swept| {
        json!({
            "kind": name,
            "removed": swept.removed,
            "bytes": swept.bytes,
            "failed": swept.failed,
            "stopped": swept.stopped,
        })
    };
    json!({
        "ok": true,
        "dry": dry,
        "completed": !dry && !report.total.stopped,
        "stopped": report.total.stopped,
        "removed": report.total.removed,
        "bytes": report.total.bytes,
        "failed": report.total.failed,
        "rules": report.rules.iter().map(|(name, swept)| row(name, swept)).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_library::sweep::remove_tree;
    use std::fs;
    use std::sync::mpsc;

    const MINUTE: Duration = Duration::from_secs(60);
    const HOUR: Duration = Duration::from_secs(60 * 60);

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn system(dir: &Path, load: &str) -> System {
        fs::write(dir.join("loadavg"), load).unwrap();
        fs::create_dir_all(dir.join("power")).unwrap();
        System {
            loadavg: dir.join("loadavg"),
            power: dir.join("power"),
            cores: 4,
            clock_synced: || true,
        }
    }

    fn sweeper(dir: &Path) -> Sweeper {
        Sweeper::open(
            dir.join("mygs/storage-sweep.json"),
            system(dir, "0.10 0.20 0.30 1/500 4242\n"),
        )
    }

    /// A sweeper opened again from the same state file, as a restarted host does.
    fn reopen(sweeper: &Sweeper) -> Sweeper {
        Sweeper::open(sweeper.0.state.clone(), sweeper.0.system.clone())
    }

    fn quiet() -> Activity {
        Activity {
            load: Some(0.1),
            ..Default::default()
        }
    }

    fn ready() -> Idle {
        Idle {
            uptime: START_DELAY,
            now: at(2_000_000_000),
            last_completed: None,
            quiet_for: QUIET_FOR,
        }
    }

    /// A rule as Part 2 writes them: retire the item by rename, then delete its contents;
    /// a leftover from a stopped pass is finished first. `stop_after_rename` breaks the
    /// quiet conditions between the two steps.
    fn retire_rule(
        name: &'static str,
        root: PathBuf,
        stop_after_rename: Option<Arc<StopFlag>>,
    ) -> Rule {
        Rule {
            name,
            run: Box::new(move |_now, dry, stop| {
                let item = root.join(name);
                let retired = root.join(format!(".removing-{name}"));
                if dry {
                    return Swept {
                        removed: item.exists() as u32,
                        ..Default::default()
                    };
                }
                if item.exists() {
                    fs::rename(&item, &retired).unwrap();
                }
                if let Some(flag) = stop_after_rename {
                    flag.set();
                }
                remove_tree(&retired, stop).unwrap()
            }),
        }
    }

    fn item(root: &Path, name: &str) {
        fs::create_dir_all(root.join(name).join("sub")).unwrap();
        for i in 0..150 {
            fs::write(root.join(name).join("sub").join(format!("f{i}")), b"x").unwrap();
        }
    }

    #[test]
    fn nothing_runs_in_the_first_30_minutes() {
        assert!(idle(&ready()));
        assert!(!idle(&Idle {
            uptime: START_DELAY - Duration::from_secs(1),
            ..ready()
        }));
        assert!(!idle(&Idle {
            uptime: Duration::ZERO,
            ..ready()
        }));
    }

    #[test]
    fn ten_quiet_minutes_must_be_unbroken() {
        assert!(!idle(&Idle {
            quiet_for: QUIET_FOR - Duration::from_secs(1),
            ..ready()
        }));
        let start = Instant::now();
        let wall = at(2_000_000_000);
        // Both clocks run together: the machine was awake the whole time.
        let mut window = QuietWindow::default();
        let mut observe =
            |quiet, after: Duration| window.observe(quiet, start + after, wall + after);
        assert_eq!(observe(true, Duration::ZERO), Duration::ZERO);
        assert_eq!(observe(true, 9 * MINUTE), 9 * MINUTE);
        // One busy sample starts the count again.
        assert_eq!(observe(false, 9 * MINUTE + SAMPLE), Duration::ZERO);
        assert_eq!(observe(true, 10 * MINUTE), Duration::ZERO);
        let quiet_for = observe(true, 19 * MINUTE);
        assert!(!idle(&Idle {
            quiet_for,
            ..ready()
        }));
        let quiet_for = observe(true, 10 * MINUTE + QUIET_FOR);
        assert!(idle(&Idle {
            quiet_for,
            ..ready()
        }));
    }

    #[test]
    fn quiet_minutes_before_a_suspend_do_not_count_after_the_wake() {
        let start = Instant::now();
        let wall = at(2_000_000_000);
        let mut window = QuietWindow::default();
        window.observe(true, start, wall);
        assert_eq!(
            window.observe(true, start + 9 * MINUTE, wall + 9 * MINUTE),
            9 * MINUTE
        );
        // Suspended for eight hours: the monotonic clock stood still.
        let woke = wall + 9 * MINUTE + 8 * HOUR;
        let look = |minutes: u32| (start + (9 + minutes) * MINUTE, woke + minutes * MINUTE);
        let (mono, clock) = look(1);
        assert_eq!(window.observe(true, mono, clock), Duration::ZERO);
        let (mono, clock) = look(10);
        assert_eq!(window.observe(true, mono, clock), 9 * MINUTE);
        let (mono, clock) = look(11);
        let quiet_for = window.observe(true, mono, clock);
        assert!(idle(&Idle {
            quiet_for,
            ..ready()
        }));
    }

    #[test]
    fn each_single_condition_keeps_the_machine_busy() {
        assert!(quiet().quiet());
        let busy = [
            Activity {
                game: true,
                ..quiet()
            },
            Activity {
                hosting: true,
                ..quiet()
            },
            Activity {
                receiving: true,
                ..quiet()
            },
            Activity {
                job: true,
                ..quiet()
            },
            Activity {
                load: Some(QUIET_LOAD),
                ..quiet()
            },
            Activity {
                load: None,
                ..quiet()
            },
            Activity {
                battery: true,
                ..quiet()
            },
            Activity {
                clock_unsure: true,
                ..quiet()
            },
        ];
        for (index, activity) in busy.iter().enumerate() {
            assert!(!activity.quiet(), "{index}");
            // A busy sample never lets the quiet window reach idle.
            let (start, wall) = (Instant::now(), at(2_000_000_000));
            let mut window = QuietWindow::default();
            window.observe(true, start, wall);
            let quiet_for = window.observe(activity.quiet(), start + QUIET_FOR, wall + QUIET_FOR);
            assert!(
                !idle(&Idle {
                    quiet_for,
                    ..ready()
                }),
                "{index}"
            );
        }
        // Jobs, load and battery do not refuse a pass the owner asks for; play does.
        assert_eq!(
            busy.iter().map(Activity::playing).collect::<Vec<_>>(),
            [true, true, true, false, false, false, false, false]
        );
    }

    #[test]
    fn load_and_battery_are_read_from_the_given_files() {
        let dir = tempfile::tempdir().unwrap();
        let system = system(dir.path(), "0.96 0.50 0.40 2/900 77\n");
        // 0.96 over 4 cores.
        assert_eq!(system.load(0.0), Some(0.24));
        assert!(system.load(0.0).unwrap() < QUIET_LOAD);
        fs::write(&system.loadavg, "1.00 0.50 0.40 2/900 77\n").unwrap();
        assert_eq!(system.load(0.0), Some(0.25));
        // The running pass's own share is taken off, never below zero.
        fs::write(&system.loadavg, "1.80 0.50 0.40 2/900 77\n").unwrap();
        assert!((system.load(OWN_LOAD).unwrap() - 0.2).abs() < 1e-9);
        fs::write(&system.loadavg, "0.30 0.50 0.40 2/900 77\n").unwrap();
        assert_eq!(system.load(OWN_LOAD), Some(0.0));
        // A machine with many cores is no quieter: the same load of the whole machine.
        fs::write(&system.loadavg, "1.20 0.50 0.40 2/900 77\n").unwrap();
        let many = System {
            cores: 32,
            ..system.clone()
        };
        assert!(many.load(0.0).unwrap() >= QUIET_LOAD);
        let two = System {
            cores: 2,
            ..system.clone()
        };
        assert_eq!(two.load(0.0), Some(0.6));
        // The pass's own share grows with the average: none at its start.
        assert_eq!(own_load(Duration::ZERO), 0.0);
        assert!((own_load(MINUTE) - 0.632).abs() < 0.001);
        assert!(own_load(10 * MINUTE) > 0.99 && own_load(HOUR) <= OWN_LOAD);
        // The clock's state comes from the given source.
        let unsynced = System {
            clock_synced: || false,
            ..system.clone()
        };
        assert!(!(unsynced.clock_synced)() && (system.clock_synced)());
        fs::write(&system.loadavg, "garbage").unwrap();
        assert_eq!(system.load(0.0), None);
        fs::remove_file(&system.loadavg).unwrap();
        assert_eq!(system.load(0.0), None);

        // A desktop: mains only.
        let supply = |name: &str, fields: &[(&str, &str)]| {
            let path = system.power.join(name);
            fs::create_dir_all(&path).unwrap();
            for (field, value) in fields {
                fs::write(path.join(field), format!("{value}\n")).unwrap();
            }
        };
        assert!(!system.on_battery());
        supply("AC", &[("type", "Mains"), ("online", "1")]);
        assert!(!system.on_battery());
        // A controller's battery is not this machine's.
        supply(
            "ps-controller-battery",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("status", "Discharging"),
            ],
        );
        assert!(!system.on_battery());
        supply("BAT0", &[("type", "Battery"), ("status", "Charging")]);
        assert!(!system.on_battery());
        supply("BAT0", &[("type", "Battery"), ("status", "Discharging")]);
        assert!(system.on_battery());
    }

    #[test]
    fn a_pass_within_24_hours_is_not_repeated_across_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        // The file an earlier run of the host left.
        fs::create_dir_all(dir.path().join("mygs")).unwrap();
        fs::write(
            dir.path().join("mygs/storage-sweep.json"),
            r#"{"version":1,"completed":2000000000}"#,
        )
        .unwrap();
        let restarted = sweeper(dir.path());
        let last = restarted.last_completed();
        assert_eq!(last, Some(at(2_000_000_000)));
        let after = |age: Duration| Idle {
            now: at(2_000_000_000) + age,
            last_completed: last,
            ..ready()
        };
        assert!(!idle(&after(Duration::ZERO)));
        assert!(!idle(&after(EVERY - Duration::from_secs(1))));
        assert!(idle(&after(EVERY)));
        // The clock set back past the last pass does not block the cleanup for ever.
        assert!(idle(&Idle {
            now: at(1_000_000_000),
            last_completed: last,
            ..ready()
        }));
    }

    #[test]
    fn block_sharing_runs_weekly_and_is_kept_beside_the_last_pass() {
        let dir = tempfile::tempdir().unwrap();
        let first = sweeper(dir.path());
        let now = at(2_000_000_000);
        assert!(first.dedupe_due(now));
        first.deduped(now);
        let saved: Value =
            serde_json::from_slice(&fs::read(dir.path().join("mygs/storage-sweep.json")).unwrap())
                .unwrap();
        assert_eq!(saved, json!({"version": 1, "deduped": 2_000_000_000u64}));
        // A pass completed later keeps the dedupe time.
        first.complete(now + HOUR);
        let restarted = reopen(&first);
        assert_eq!(restarted.last_completed(), Some(now + HOUR));
        assert!(!restarted.dedupe_due(now + 6 * 24 * HOUR));
        assert!(restarted.dedupe_due(now + 7 * 24 * HOUR));
        // The clock set back does not block it for ever.
        assert!(restarted.dedupe_due(at(1_000_000_000)));
    }

    #[test]
    fn a_damaged_or_newer_state_file_reads_as_never_completed() {
        for text in [
            "{",
            r#"{"version":2,"completed":2000000000}"#,
            r#"{"version":1}"#,
        ] {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir_all(dir.path().join("mygs")).unwrap();
            fs::write(dir.path().join("mygs/storage-sweep.json"), text).unwrap();
            assert_eq!(sweeper(dir.path()).last_completed(), None, "{text}");
        }
    }

    #[tokio::test]
    async fn a_completed_pass_is_recorded_privately_and_survives_a_restart() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        item(dir.path(), "old");
        let first = sweeper(dir.path());
        assert_eq!(first.last_completed(), None);
        let now = at(2_000_000_000);
        let report = first
            .pass(
                vec![retire_rule("old", dir.path().to_owned(), None)],
                now,
                false,
                Default::default(),
            )
            .await
            .unwrap();
        assert!(!report.total.stopped);
        // 150 files, `sub` and the item folder.
        assert_eq!(report.total.removed, 152);
        assert_eq!(report.rules.len(), 1);
        assert!(!dir.path().join("old").exists() && !dir.path().join(".removing-old").exists());
        assert_eq!(first.last_completed(), Some(now));

        let state = dir.path().join("mygs/storage-sweep.json");
        let saved: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        assert_eq!(saved, json!({"version": 1, "completed": 2_000_000_000u64}));
        assert_eq!(
            fs::metadata(&state).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let folder = fs::metadata(state.parent().unwrap()).unwrap();
        assert_eq!(folder.permissions().mode() & 0o777, 0o700);

        let restarted = sweeper(dir.path());
        assert_eq!(restarted.last_completed(), Some(now));
        assert!(!idle(&Idle {
            now: now + 23 * HOUR,
            last_completed: restarted.last_completed(),
            ..ready()
        }));
    }

    #[tokio::test]
    async fn a_pass_stopped_midway_records_nothing_and_the_next_pass_finishes_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        item(&root, "first");
        item(&root, "second");
        let sweeper = sweeper(&root);
        let now = at(2_000_000_000);

        // The machine gets busy right after `first` was retired.
        let stop = Arc::new(StopFlag::default());
        let rules = vec![
            retire_rule("first", root.clone(), Some(stop.clone())),
            retire_rule("second", root.clone(), None),
        ];
        let report = sweeper.pass(rules, now, false, stop).await.unwrap();
        assert!(report.total.stopped);
        assert_eq!(report.total.failed, 0);
        // `first` is fully retired (no reader sees a half-deleted item), `second` is intact.
        assert_eq!(report.rules.len(), 1);
        assert!(!root.join("first").exists());
        assert!(root.join(".removing-first").exists());
        assert_eq!(fs::read_dir(root.join("second/sub")).unwrap().count(), 150);
        assert!(!root.join(".removing-second").exists());
        // No completion: not in memory, not on disk, not after a restart.
        assert_eq!(sweeper.last_completed(), None);
        assert!(!root.join("mygs/storage-sweep.json").exists());
        assert_eq!(reopen(&sweeper).last_completed(), None);

        // The next idle window finishes the leftover and the rest, then records the pass.
        let rules = vec![
            retire_rule("first", root.clone(), None),
            retire_rule("second", root.clone(), None),
        ];
        let later = now + HOUR;
        let report = sweeper
            .pass(rules, later, false, Default::default())
            .await
            .unwrap();
        assert!(!report.total.stopped);
        assert_eq!(report.rules.len(), 2);
        for name in ["first", ".removing-first", "second", ".removing-second"] {
            assert!(!root.join(name).exists(), "{name}");
        }
        assert_eq!(sweeper.last_completed(), Some(later));
        assert_eq!(reopen(&sweeper).last_completed(), Some(later));
    }

    #[tokio::test]
    async fn a_pass_that_is_already_stopped_runs_no_rule() {
        let dir = tempfile::tempdir().unwrap();
        item(dir.path(), "kept");
        let sweeper = sweeper(dir.path());
        let stop = Arc::new(StopFlag::default());
        stop.set();
        let rules = vec![retire_rule("kept", dir.path().to_owned(), None)];
        let report = sweeper.pass(rules, at(1), false, stop).await.unwrap();
        assert!(report.total.stopped && report.rules.is_empty());
        assert!(dir.path().join("kept/sub/f0").exists());
        assert_eq!(sweeper.last_completed(), None);
    }

    #[tokio::test]
    async fn a_dry_pass_removes_nothing_and_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        item(dir.path(), "old");
        let sweeper = sweeper(dir.path());
        let rules = vec![retire_rule("old", dir.path().to_owned(), None)];
        let report = sweeper
            .pass(rules, at(1), true, Default::default())
            .await
            .unwrap();
        assert_eq!(report.total.removed, 1);
        assert_eq!(
            fs::read_dir(dir.path().join("old/sub")).unwrap().count(),
            150
        );
        assert_eq!(sweeper.last_completed(), None);
        assert!(!dir.path().join("mygs/storage-sweep.json").exists());
        let reply = reply(&report, true);
        assert_eq!(reply["completed"], false);
        assert_eq!(reply["rules"][0]["kind"], "old");
        assert_eq!(reply["rules"][0]["removed"], 1);
    }

    #[tokio::test]
    async fn a_failing_rule_is_counted_and_the_pass_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        item(dir.path(), "after");
        let sweeper = sweeper(dir.path());
        let rules = vec![
            Rule {
                name: "broken",
                run: Box::new(|_, _, _| panic!("fixture rule failure")),
            },
            retire_rule("after", dir.path().to_owned(), None),
        ];
        let report = sweeper
            .pass(rules, at(5), false, Default::default())
            .await
            .unwrap();
        assert_eq!(report.rules[0].1.failed, 1);
        assert_eq!(report.total.failed, 1);
        assert!(!report.total.stopped);
        assert!(!dir.path().join("after").exists());
        assert_eq!(sweeper.last_completed(), Some(at(5)));
    }

    /// A launch takes the owner's lock (here a mutex standing for a store or tool lock) and
    /// runs on the async runtime. Neither waits while the pass deletes file contents.
    #[tokio::test(flavor = "current_thread")]
    async fn a_launch_during_a_pass_does_not_wait_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        item(&root, "big");
        let sweeper = sweeper(&root);
        let owner_lock = Arc::new(Mutex::new(()));
        let (deleting, is_deleting) = mpsc::channel::<()>();
        let (go_on, may_go_on) = mpsc::channel::<()>();
        let rule = Rule {
            name: "big",
            run: Box::new({
                let (root, owner_lock) = (root.clone(), owner_lock.clone());
                move |_now, _dry, stop| {
                    {
                        // Step 1, under the owner's lock: decide and rename only.
                        let _held = owner_lock.lock().unwrap();
                        fs::rename(root.join("big"), root.join(".removing-big")).unwrap();
                    }
                    // Step 2, with no lock: the slow part, held here mid-deletion.
                    deleting.send(()).unwrap();
                    may_go_on.recv().unwrap();
                    remove_tree(&root.join(".removing-big"), stop).unwrap()
                }
            }),
        };
        let stop = Arc::new(StopFlag::default());
        let pass = tokio::spawn({
            let (sweeper, stop) = (sweeper.clone(), stop.clone());
            async move { sweeper.pass(vec![rule], at(9), false, stop).await }
        });
        // The single runtime thread stays free while the pass thread works.
        while is_deleting.try_recv().is_err() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(!pass.is_finished());
        // The launch gets the owner's lock at once and sees the item gone, not half-deleted.
        assert!(owner_lock.try_lock().is_ok());
        assert!(!root.join("big").exists());
        // A second pass asked for meanwhile is refused at once instead of queueing.
        assert!(
            sweeper
                .pass(vec![], at(9), false, Default::default())
                .await
                .is_none()
        );
        // The launch makes the host busy: the pass stops and leaves the rest for later.
        stop.set();
        go_on.send(()).unwrap();
        let report = pass.await.unwrap().unwrap();
        assert!(report.total.stopped);
        assert_eq!(report.total.removed, 0);
        assert!(root.join(".removing-big/sub/f0").exists());
        assert_eq!(sweeper.last_completed(), None);
        // The flag is free again for the next idle window.
        assert!(
            sweeper
                .pass(vec![], at(9), true, Default::default())
                .await
                .is_some()
        );
    }

    #[test]
    fn only_the_sweep_thread_gets_the_lowest_priority() {
        const WHO_PROCESS: libc::c_int = 1;
        fn priorities() -> (libc::c_int, libc::c_long) {
            // SAFETY: plain system calls reading the calling thread's priorities.
            unsafe {
                let thread = libc::syscall(libc::SYS_gettid) as libc::id_t;
                (
                    libc::getpriority(libc::PRIO_PROCESS, thread),
                    libc::syscall(libc::SYS_ioprio_get, WHO_PROCESS, 0) >> 13,
                )
            }
        }
        let before = priorities();
        let lowered = std::thread::spawn(|| {
            lower_thread_priority();
            priorities()
        })
        .join()
        .unwrap();
        // Nice 19; the idle I/O class (3) is `remove_tree`'s, for the deletion only.
        assert_eq!(lowered, (19, before.1));
        assert_eq!(priorities(), before);
        assert_ne!(before.1, 3);
    }
}
