//! Private, opt-in video evidence. Call `init` before starting media callbacks.
//! Producers only reserve bounded memory and try_send; one writer owns all disk I/O.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{BufWriter, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub const MAX_PIXEL_BYTES: usize = 32 * 1024 * 1024 - 64 * 1024;

#[derive(Clone, Copy)]
pub struct Limits {
    pub duration: Duration,
    pub disk_bytes: usize,
    pub queue_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            duration: Duration::from_secs(20),
            disk_bytes: 256 * 1024 * 1024,
            queue_bytes: 32 * 1024 * 1024,
        }
    }
}
#[derive(Default)]
struct Counters {
    accepted: AtomicU64,
    rejected: AtomicU64,
    queued: AtomicUsize,
    disk_reserved: AtomicUsize,
    failed: AtomicBool,
    closed: AtomicBool,
    queue_rejected: AtomicU64,
    budget_rejected: AtomicU64,
    deadline_rejected: AtomicU64,
    first: OnceLock<Instant>,
}
#[derive(Debug)]
pub struct Stats {
    pub accepted: u64,
    pub rejected: u64,
    pub queued_bytes: usize,
    pub failed: bool,
}
struct Entry {
    meta: Value,
    bytes: Vec<u8>,
    cost: usize,
}
pub struct Recorder {
    send: mpsc::SyncSender<Entry>,
    c: Arc<Counters>,
    limits: Limits,
    directory: PathBuf,
    done: std::sync::Mutex<mpsc::Receiver<()>>,
    created: Instant,
}
fn directory(path: &Path) -> Result<File> {
    ensure!(path.is_absolute(), "diagnostics root must be absolute");
    // Walk every component using directory FDs: neither ancestor symlinks nor
    // path replacement can redirect the eventual writes.
    let mut fd = File::open("/")?;
    use std::os::fd::{AsRawFd, FromRawFd};
    for part in path.components() {
        match part {
            Component::RootDir => {}
            Component::Normal(name) => {
                use std::os::unix::ffi::OsStrExt;
                let name = std::ffi::CString::new(name.as_bytes())?;
                let raw = unsafe {
                    libc::openat(
                        fd.as_raw_fd(),
                        name.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                ensure!(
                    raw >= 0,
                    "diagnostics root contains unavailable/symlink component"
                );
                fd = unsafe { File::from_raw_fd(raw) };
            }
            _ => anyhow::bail!("diagnostics root must not contain parent components"),
        }
    }
    let m = fd.metadata()?;
    ensure!(
        m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
        "diagnostics root must be owner-only and owned by current UID"
    );
    Ok(fd)
}
impl Recorder {
    pub fn open(root: &Path, limits: Limits) -> Result<Self> {
        ensure!(
            !limits.duration.is_zero()
                && limits.duration <= Duration::from_secs(120)
                && limits.disk_bytes >= 1024
                && limits.disk_bytes <= 1024 * 1024 * 1024
                && limits.queue_bytes <= 64 * 1024 * 1024,
            "diagnostic limits exceed hard bounds"
        );
        let created = Instant::now();
        let root_fd = directory(root)?;
        use std::os::fd::AsRawFd;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "trace-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let c_name = std::ffi::CString::new(name.clone())?;
        ensure!(
            unsafe { libc::mkdirat(root_fd.as_raw_fd(), c_name.as_ptr(), 0o700) } == 0,
            "diagnostic run directory already exists or unavailable"
        );
        // Retain root FD throughout writing; /proc/self/fd references the verified inode.
        let private = PathBuf::from(format!("/proc/self/fd/{}", root_fd.as_raw_fd())).join(&name);
        let events = open(&private.join("events.jsonl"))?;
        let (send, receive) = mpsc::sync_channel::<Entry>(128);
        let (done_tx, done) = mpsc::channel();
        let c = Arc::new(Counters::default());
        let counters = c.clone();
        std::thread::Builder::new()
            .name("mygs-video-evidence".into())
            .spawn(move || {
                let _root = root_fd;
                let mut events = BufWriter::with_capacity(64*1024,events);
                let mut sequence = 0u64;
                loop {
                    if counters.first.get().is_some_and(|t| t.elapsed() >= limits.duration) {
                        counters.closed.store(true, Ordering::Release);
                    }
                    match receive.recv_timeout(Duration::from_millis(50)) {
                        Ok(mut entry) => {
                            let result = (|| -> Result<()> {
                                if !entry.bytes.is_empty() {
                                    let name = format!("{sequence:08}.bin");
                                    entry.meta["payload"] = json!(name);
                                    entry.meta["bytes"] = json!(entry.bytes.len());
                                    entry.meta["sha256"] = json!(format!("{:x}", Sha256::digest(&entry.bytes)));
                                    open(&private.join(name))?.write_all(&entry.bytes)?;
                                }
                                serde_json::to_writer(&mut events, &entry.meta)?;
                                events.write_all(b"\n")?;
                                // Lifecycle and 1Hz audio evidence must be visible live
                                // and survive exit. Only this writer performs I/O.
                                if matches!(entry.meta["stage"].as_str(), Some("launch_guard" | "cleanup_boundary" | "audio_host" | "audio_receiver")) { events.flush()?; }
                                Ok(())
                            })();
                            counters.queued.fetch_sub(entry.cost, Ordering::AcqRel);
                            sequence += 1;
                            if result.is_err() {
                                counters.failed.store(true, Ordering::Release);
                                counters.closed.store(true, Ordering::Release);
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if counters.closed.load(Ordering::Acquire) { break; }
                        }
                    }
                }
                let summary = json!({
                    "schema": 1, "stage": "recorder_summary", "pid": std::process::id(),
                    "accepted": counters.accepted.load(Ordering::Acquire),
                    "rejected": counters.rejected.load(Ordering::Acquire),
                    "failed": counters.failed.load(Ordering::Acquire),
                    "reserved_bytes": counters.disk_reserved.load(Ordering::Acquire),
                    "first_video_elapsed_ns": counters.first.get().map(|t| t.saturating_duration_since(created).as_nanos() as u64),
                    "queue_rejected": counters.queue_rejected.load(Ordering::Acquire),
                    "budget_rejected": counters.budget_rejected.load(Ordering::Acquire),
                    "deadline_rejected": counters.deadline_rejected.load(Ordering::Acquire),
                    "duration_limit_ms": limits.duration.as_millis(),
                    "disk_limit_bytes": limits.disk_bytes,
                    "window_completed": counters.first.get().is_some_and(|t| t.elapsed() >= limits.duration)
                });
                let _ = serde_json::to_writer(&mut events, &summary);
                let _ = events.write_all(b"\n");
                let _ = events.flush();
                let _ = done_tx.send(());
            })?;
        Ok(Self {
            send,
            c,
            limits,
            directory: root.join(name),
            done: std::sync::Mutex::new(done),
            created,
        })
    }
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn is_recording(&self) -> bool {
        !self.c.closed.load(Ordering::Acquire)
            && !self.c.failed.load(Ordering::Acquire)
            && self
                .c
                .first
                .get()
                .is_none_or(|t| t.elapsed() < self.limits.duration)
    }
    pub fn record(&self, mut meta: Value, bytes: Option<&[u8]>) -> bool {
        let reject = || {
            self.c.rejected.fetch_add(1, Ordering::Relaxed);
            false
        };
        if self.c.closed.load(Ordering::Acquire) || self.c.failed.load(Ordering::Acquire) {
            return reject();
        }
        if !meta.is_object() {
            return reject();
        }
        let metadata = matches!(
            meta["stage"].as_str(),
            Some(
                "launch_guard"
                    | "cleanup_boundary"
                    | "stream_reply"
                    | "capture_config"
                    | "receiver_config"
                    | "decoder_policy"
                    | "audio_host"
                    | "audio_receiver"
            )
        );
        if !metadata {
            self.c.first.get_or_init(Instant::now);
        }
        if self
            .c
            .first
            .get()
            .is_some_and(|t| t.elapsed() >= self.limits.duration)
        {
            self.c.deadline_rejected.fetch_add(1, Ordering::Relaxed);
            self.c.closed.store(true, Ordering::Release);
            return reject();
        }
        meta["schema"] = json!(1);
        meta["monotonic_ns"] = json!(monotonic_ns());
        meta["local_elapsed_ns"] = json!(self.created.elapsed().as_nanos() as u64);
        let cost = meta
            .to_string()
            .len()
            .saturating_add(bytes.map_or(0, |b| b.len()))
            .saturating_add(512);
        if self
            .c
            .queued
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_add(cost)
                    .filter(|n| *n <= self.limits.queue_bytes)
            })
            .is_err()
        {
            self.c.queue_rejected.fetch_add(1, Ordering::Relaxed);
            return reject();
        }
        if self
            .c
            .disk_reserved
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_add(cost).filter(|n| *n <= self.limits.disk_bytes)
            })
            .is_err()
        {
            self.c.budget_rejected.fetch_add(1, Ordering::Relaxed);
            self.c.queued.fetch_sub(cost, Ordering::AcqRel);
            return reject();
        }
        let entry = Entry {
            meta,
            bytes: bytes.unwrap_or_default().to_vec(),
            cost,
        };
        if self.send.try_send(entry).is_err() {
            self.c.queue_rejected.fetch_add(1, Ordering::Relaxed);
            self.c.queued.fetch_sub(cost, Ordering::AcqRel);
            self.c.disk_reserved.fetch_sub(cost, Ordering::AcqRel);
            return reject();
        }
        self.c.accepted.fetch_add(1, Ordering::Relaxed);
        true
    }
    pub fn stats(&self) -> Stats {
        Stats {
            accepted: self.c.accepted.load(Ordering::Acquire),
            rejected: self.c.rejected.load(Ordering::Acquire),
            queued_bytes: self.c.queued.load(Ordering::Acquire),
            failed: self.c.failed.load(Ordering::Acquire),
        }
    }
    /// Operator/test shutdown only, never called on capture or decoder callbacks.
    pub fn finish(&self, timeout: Duration) {
        self.c.closed.store(true, Ordering::Release);
        let _ = self.done.lock().unwrap().recv_timeout(timeout);
    }
}
fn open(path: &Path) -> Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .context("create private video evidence")
}
static GLOBAL: OnceLock<Option<Recorder>> = OnceLock::new();
fn configured_limits(seconds: Option<&str>, max_mib: Option<&str>) -> Result<Limits> {
    let seconds = seconds
        .unwrap_or("20")
        .parse::<u64>()
        .context("diagnostic seconds must be an integer")?;
    let mib = max_mib
        .unwrap_or("256")
        .parse::<usize>()
        .context("diagnostic disk MiB must be an integer")?;
    ensure!(
        (1..=120).contains(&seconds),
        "diagnostic duration must be 1..120 seconds"
    );
    ensure!(
        (16..=1024).contains(&mib),
        "diagnostic disk cap must be 16..1024 MiB"
    );
    Ok(Limits {
        duration: Duration::from_secs(seconds),
        disk_bytes: mib * 1024 * 1024,
        ..Limits::default()
    })
}
pub fn init() {
    init_lifecycle();
    GLOBAL.get_or_init(|| {
        let root = std::env::var_os("MYGS_VIDEO_DIAGNOSTICS")?;
        let seconds=std::env::var("MYGS_VIDEO_DIAGNOSTICS_SECONDS").ok();
        let max_mib=std::env::var("MYGS_VIDEO_DIAGNOSTICS_MAX_MIB").ok();
        let limits=match configured_limits(seconds.as_deref(),max_mib.as_deref()) {
            Ok(limits)=>limits,
            Err(error)=>{eprintln!("MyGS video diagnostics unavailable: {error}");return None;}
        };
        match Recorder::open(Path::new(&root), limits) {
            Ok(recorder) => Some(recorder),
            Err(_) => {
                eprintln!("MyGS video diagnostics unavailable: root must be an existing owner-only nonsymlink absolute directory with writable space");
                None
            }
        }
    });
}
// Video sampling can finish long before launch closure: use its own bounded stream.
static LIFECYCLE: OnceLock<Option<Recorder>> = OnceLock::new();
pub fn init_lifecycle() {
    LIFECYCLE.get_or_init(|| {
        let root = std::env::var_os("MYGS_VIDEO_DIAGNOSTICS")?;
        Recorder::open(
            Path::new(&root),
            Limits {
                disk_bytes: 1024 * 1024,
                queue_bytes: 64 * 1024,
                ..Limits::default()
            },
        )
        .ok()
    });
}
pub fn lifecycle_active() -> Option<&'static Recorder> {
    LIFECYCLE.get().and_then(Option::as_ref)
}
pub fn lifecycle_event(meta: impl FnOnce() -> Value) {
    if let Some(recorder) = lifecycle_active() {
        recorder.record(meta(), None);
    }
}
/// This is a local-machine correlation clock, never a cross-machine latency clock.
pub fn monotonic_ns() -> Option<u64> {
    let mut stamp = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut stamp) } != 0 {
        return None;
    }
    u64::try_from(stamp.tv_sec)
        .ok()?
        .checked_mul(1_000_000_000)?
        .checked_add(u64::try_from(stamp.tv_nsec).ok()?)
}
pub fn active() -> Option<&'static Recorder> {
    GLOBAL.get().and_then(Option::as_ref)
}
pub fn event(meta: impl FnOnce() -> Value, bytes: Option<&[u8]>) {
    if let Some(r) = recording() {
        r.record(meta(), bytes);
    }
}
pub fn recording() -> Option<&'static Recorder> {
    active().filter(|r| r.is_recording())
}
/// At most twelve full pixel samples spread over the video window. Sampling
/// uses source PTS (not arrival or an unsynchronized machine clock).
pub struct Sampler {
    last: Option<u64>,
    count: u8,
    step_ns: u64,
}
impl Default for Sampler {
    fn default() -> Self {
        Self::new(active().map_or(Duration::from_secs(20), |r| r.limits.duration))
    }
}
impl Sampler {
    pub fn new(duration: Duration) -> Self {
        Self {
            last: None,
            count: 0,
            step_ns: (duration.as_nanos() / 12)
                .max(1_000_000_000)
                .min(u64::MAX as u128) as u64,
        }
    }
    pub fn take(&mut self, pts: u64) -> bool {
        let bucket = pts / self.step_ns;
        if self.count >= 12 || self.last == Some(bucket) {
            return false;
        }
        self.last = Some(bucket);
        self.count += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_gameplay_recording_has_an_explicit_disk_cap_without_queue_growth() {
        let defaults = configured_limits(None, None).unwrap();
        assert_eq!(defaults.duration, Duration::from_secs(20));
        assert_eq!(defaults.disk_bytes, 256 * 1024 * 1024);
        let gameplay = configured_limits(Some("90"), Some("512")).unwrap();
        assert_eq!(gameplay.duration, Duration::from_secs(90));
        assert_eq!(gameplay.disk_bytes, 512 * 1024 * 1024);
        assert_eq!(gameplay.queue_bytes, defaults.queue_bytes);
        assert_eq!(Sampler::new(gameplay.duration).step_ns, 7_500_000_000);
        for (seconds, mib) in [
            ("0", "512"),
            ("121", "512"),
            ("90", "0"),
            ("90", "1025"),
            ("bad", "512"),
            ("90", "bad"),
        ] {
            assert!(configured_limits(Some(seconds), Some(mib)).is_err());
        }
    }
    #[test]
    fn lifecycle_evidence_survives_video_duration_without_starting_pixel_window() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let recorder = Recorder::open(
            root.path(),
            Limits {
                duration: Duration::from_millis(1),
                ..Limits::default()
            },
        )
        .unwrap();
        assert!(recorder.record(json!({"stage":"launch_guard","event":"entry"}), None));
        assert!(recorder.record(json!({"stage":"audio_host","event":"first"}), None));
        std::thread::sleep(Duration::from_millis(5));
        assert!(recorder.record(json!({"stage":"cleanup_boundary","event":"term"}), None));
        assert!(recorder.record(json!({"stage":"launch_guard","event":"exit"}), None));
        assert!(recorder.record(json!({"stage":"audio_receiver","event":"late"}), None));
        recorder.finish(Duration::from_secs(1));
        let events = std::fs::read_to_string(recorder.directory().join("events.jsonl")).unwrap();
        assert!(events.contains("\"event\":\"exit\""));
        assert_eq!(recorder.stats().accepted, 5);
    }
    #[test]
    fn audio_snapshots_are_complete_and_visible_before_recorder_finish() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let recorder = Recorder::open(root.path(), Limits::default()).unwrap();
        let mut observed = Vec::new();
        for stage in ["audio_host", "audio_receiver"] {
            assert!(recorder.record(json!({"stage":stage}), None));
            let deadline = Instant::now() + Duration::from_secs(1);
            while recorder.stats().queued_bytes != 0 && Instant::now() < deadline {
                std::thread::yield_now();
            }
            assert_eq!(
                recorder.stats().queued_bytes,
                0,
                "writer did not consume snapshot"
            );
            observed
                .push(std::fs::read_to_string(recorder.directory().join("events.jsonl")).unwrap());
        }
        // Read above, while the recorder is still open. Finish cannot rescue an
        // unflushed snapshot in these observations (as at static-process exit).
        recorder.finish(Duration::from_secs(1));
        for (index, text) in observed.iter().enumerate() {
            assert!(
                text.ends_with('\n'),
                "audio snapshot was not flushed as complete JSONL"
            );
            let rows = text
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(rows.len(), index + 1);
        }
    }
    #[test]
    fn stalled_writer_cannot_block_or_expand_the_producer_queue() {
        // A real sync_channel with its consumer held idle exercises the same
        // backpressure boundary as a writer stalled in the filesystem.
        let (send, _receive) = mpsc::sync_channel(1);
        let (_done_tx, done) = mpsc::channel();
        let recorder = Recorder {
            send,
            c: Arc::new(Counters::default()),
            limits: Limits::default(),
            directory: PathBuf::new(),
            done: std::sync::Mutex::new(done),
            created: Instant::now(),
        };
        let begin = Instant::now();
        for _ in 0..10000 {
            recorder.record(json!({"stage":"encoded"}), Some(&[7; 1024]));
        }
        assert!(begin.elapsed() < Duration::from_secs(1));
        assert_eq!(recorder.stats().accepted, 1);
        assert_eq!(recorder.stats().rejected, 9999);
        assert!(recorder.stats().queued_bytes < 2048);
    }
    #[test]
    fn samples_cover_the_window_instead_of_only_startup() {
        let mut sampler = Sampler::new(Duration::from_secs(120));
        let selected = (0..120)
            .filter(|s| sampler.take(s * 1_000_000_000))
            .collect::<Vec<_>>();
        assert_eq!(selected, (0..120).step_by(10).collect::<Vec<_>>());
    }
}
