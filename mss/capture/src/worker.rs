//! Internal owned-process containment, not a network protocol. Payloads/PTS pass unchanged.
use super::*;
use mss_media::{OwnedPipeWireTarget, OwnedTargetGuard, OwnedTargetSpec, PipeWireConnection};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    process::{Child, ChildStdin, Command, Stdio},
    sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    time::{Duration, Instant},
};
/// The worker's stderr for the latest session (`capture.log` beside the host log).
const CAPTURE_LOG_BYTES: u64 = 4 * 1024 * 1024;
const VIDEO: u8 = 1;
const AUDIO: u8 = 2;
const PROBE: u8 = 3;
const BASE: u8 = 4;
const ERROR: u8 = 5;
const LIVE_BITRATE: u8 = 6;
/// `pts` is the source kind (`SOURCE_SDR`, `SOURCE_HDR`).
const SOURCE: u8 = 7;
const VIDEO_KEYFRAME: u8 = 8;
/// `pts` is the next video AU's encode time in nanoseconds.
const ENCODE_TIME: u8 = 9;
/// Before a video frame of the same `pts`: it is a recovery point; the data is the PTS
/// (8 bytes, little endian) it references nothing after (`CapturePacket::recovery_after`).
const RECOVERY: u8 = 10;
/// Encoder reported to the host. 0 is GStreamer, 1 is FFmpeg, higher values are direct NVENC
/// encoder's engines doubled, plus one when it splits frames.
const BACKEND: u8 = 11;
/// `pts` is the next video AU's game present to encoder input (`CapturePacket::capture_ns`).
const CAPTURE_TIME: u8 = 12;
/// `pts` is the next video AU's game present to capture timestamp.
const PRESENT_TO_CAPTURE: u8 = 13;
/// The VA driver refused a frame import and the worker copied it through memory.
const VA_MEMORY: u8 = 14;
const MAX_REQUEST: usize = 16 * 1024;
const MAX_ERROR: usize = 4096;
#[derive(Serialize, Deserialize)]
struct Request {
    target: OwnedTargetSpec,
    fd: i32,
    video: VideoConfig,
    audio_server: String,
    audio_sink: String,
    video_do_timestamp: bool,
    audio_do_timestamp: bool,
    approximate: bool,
    probe: bool,
    #[serde(default = "gpu_default")]
    gpu: bool,
    #[serde(default)]
    audio_channels: u8,
    #[serde(default)]
    user_audio: bool,
}
fn gpu_default() -> bool {
    true
}

struct Frame {
    kind: u8,
    pts: u64,
    data: Vec<u8>,
    encode_ns: Option<u64>,
    capture_ns: Option<u64>,
    present_to_capture_ns: Option<u64>,
}
fn write_frame(writer: &mut impl Write, kind: u8, pts: u64, data: &[u8]) -> Result<()> {
    ensure!(
        data.len() <= MAX_CAPTURE_PAYLOAD,
        "worker payload too large"
    );
    writer.write_all(&[kind])?;
    writer.write_all(&pts.to_le_bytes())?;
    writer.write_all(&(data.len() as u32).to_le_bytes())?;
    writer.write_all(data)?;
    writer.flush()?;
    Ok(())
}
fn read_frame(reader: &mut impl Read) -> Result<Frame> {
    let mut header = [0u8; 13];
    reader.read_exact(&mut header)?;
    let kind = header[0];
    let pts = u64::from_le_bytes(header[1..9].try_into().unwrap());
    let length = u32::from_le_bytes(header[9..13].try_into().unwrap()) as usize;
    ensure!(
        match kind {
            VIDEO | VIDEO_KEYFRAME => length > 0 && length <= MAX_CAPTURE_PAYLOAD,
            AUDIO => crate::audio_unit(length),
            PROBE | RECOVERY => length == 8,
            BASE | LIVE_BITRATE | SOURCE | ENCODE_TIME | BACKEND | CAPTURE_TIME
            | PRESENT_TO_CAPTURE | VA_MEMORY => length == 0,
            ERROR => length > 0 && length <= MAX_ERROR,
            _ => false,
        },
        "invalid capture worker frame"
    );
    let mut data = vec![0; length];
    reader.read_exact(&mut data)?;
    Ok(Frame {
        kind,
        pts,
        data,
        encode_ns: None,
        capture_ns: None,
        present_to_capture_ns: None,
    })
}
fn backend_tag(direct: Option<(i32, bool)>, external: bool) -> u64 {
    match direct {
        Some((engines, split)) => engines.max(1) as u64 * 2 + u64::from(split),
        None => u64::from(external),
    }
}

fn backend_line(pts: u64) -> String {
    match pts {
        0 => "encoder backend: GStreamer element".into(),
        1 => "encoder backend: FFmpeg".into(),
        direct => format!(
            "encoder backend: NVENC direct, {} engine(s), split-frame {}",
            direct / 2,
            if direct % 2 == 1 { "on" } else { "off" }
        ),
    }
}
/// Queue `frame` for the consumer within both bounds. `Err(Some(frame))` hands it back when
/// there is no room, `Err(None)` when the consumer is gone.
fn offer(
    send: &mpsc::Sender<Frame>,
    queued_bytes: &std::sync::atomic::AtomicUsize,
    frame: Frame,
) -> std::result::Result<(), Option<Frame>> {
    let bytes = frame.data.len();
    if queued_bytes.fetch_add(bytes, Ordering::AcqRel) + bytes > MAX_QUEUED_BYTES {
        queued_bytes.fetch_sub(bytes, Ordering::AcqRel);
        return Err(Some(frame));
    }
    send.try_send(frame).map_err(|error| {
        queued_bytes.fetch_sub(bytes, Ordering::AcqRel);
        match error {
            mpsc::error::TrySendError::Full(frame) => Some(frame),
            mpsc::error::TrySendError::Closed(_) => None,
        }
    })
}

/// What the reader does when the consumer has no room. Audio is dropped alone. A dropped video
/// frame breaks every frame after it, so video is then dropped up to the next key frame, which
/// is asked for at once and again every half second. In-process capture uses it too.
#[derive(Default)]
pub(crate) struct Shed {
    awaiting_key: bool,
    /// The consumer was still full after a wait: later frames are shed without another.
    stalled: bool,
    /// The shedding line was logged; cleared only once no key frame is awaited, so a slow
    /// drain that queues audio between drops logs one line per episode.
    logged: bool,
    asked: Option<Instant>,
    dropped: u64,
}
impl Shed {
    const WAIT: Duration = Duration::from_millis(50);
    pub(crate) const ASK_EVERY: Duration = Duration::from_millis(500);

    /// The worker frame kind of a packet.
    pub(crate) fn kind(kind: CaptureKind, keyframe: bool) -> u8 {
        match (kind, keyframe) {
            (CaptureKind::Audio, _) => AUDIO,
            (CaptureKind::Video, true) => VIDEO_KEYFRAME,
            (CaptureKind::Video, false) => VIDEO,
        }
    }
    /// False for video that cannot be decoded after a dropped frame.
    pub(crate) fn admits(&mut self, kind: u8) -> bool {
        let admitted = !(self.awaiting_key && kind == VIDEO);
        self.dropped += u64::from(!admitted);
        admitted
    }
    fn wait(&self) -> Duration {
        if self.stalled {
            Duration::ZERO
        } else {
            Self::WAIT
        }
    }
    pub(crate) fn queued(&mut self, kind: u8) {
        self.stalled = false;
        if kind == VIDEO_KEYFRAME && std::mem::take(&mut self.awaiting_key) {
            self.asked = None;
            mygs_library::log::line(
                "video",
                &format!(
                    "capture queue recovered: {} packets shed",
                    std::mem::take(&mut self.dropped)
                ),
            );
        }
        self.logged &= self.awaiting_key;
    }
    /// A frame found no room after the wait.
    pub(crate) fn dropped(&mut self, kind: u8) {
        if !std::mem::replace(&mut self.logged, true) {
            mygs_library::log::line(
                "video",
                "capture queue full: shedding until the stream catches up",
            );
        }
        self.stalled = true;
        self.dropped += 1;
        if matches!(kind, VIDEO | VIDEO_KEYFRAME) {
            self.awaiting_key = true;
        }
    }
    /// True when a key frame must be asked for now.
    pub(crate) fn ask_due(&mut self, now: Instant) -> bool {
        let due = self.awaiting_key
            && self
                .asked
                .is_none_or(|asked| now.duration_since(asked) >= Self::ASK_EVERY);
        if due {
            self.asked = Some(now);
        }
        due
    }
}
pub(super) fn helper_path() -> Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    let mut dir = exe.parent().context("capture executable directory")?;
    if matches!(
        dir.file_name().and_then(|n| n.to_str()),
        Some("deps" | "examples")
    ) {
        dir = dir.parent().context("capture build directory")?;
    }
    let path = dir.join(mygs_library::programs::CAPTURE);
    ensure!(
        path.is_file(),
        "build/install sibling capture-station before native PipeWire capture"
    );
    Ok(path)
}
fn parent_death(command: &mut Command) {
    let parent = unsafe { libc::getpid() };
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 || libc::getppid() != parent
            {
                return Err(std::io::Error::other("capture supervisor unavailable"));
            }
            Ok(())
        });
    }
}
pub(super) struct WorkerCapture {
    child: Child,
    control: Arc<std::sync::Mutex<Option<ChildStdin>>>,
    reader: Option<std::thread::JoinHandle<()>>,
    packets: mpsc::Receiver<Frame>,
    state: Arc<Shared>,
    stopped: Arc<AtomicBool>,
    base: Arc<AtomicU64>,
    live_bitrate: Arc<AtomicU32>,
    target_kbps: Arc<AtomicU32>,
    observer: Option<Arc<dyn Fn(u64, f64) + Send + Sync>>,
    /// A `RECOVERY` frame waiting for its video frame: (frame PTS, recovery_after).
    recovery: Option<(u64, u64)>,
    guard: Option<OwnedTargetGuard>,
    // The parent's original fd/graph outlive all child protocol references.
    _connection: Arc<PipeWireConnection>,
}
/// Stream sessions capture audio only from the owned media graph. A local take-over
/// captures the user's own server instead, whose clock is not the graph's.
fn check_audio_server(
    audio_server: &str,
    audio_sink: &str,
    target: &OwnedTargetSpec,
    user_audio: bool,
    approximate: bool,
) -> Result<()> {
    if user_audio {
        ensure!(
            approximate,
            "audio on the user's server needs separate-clock capture"
        );
        ensure!(!audio_server.is_empty(), "user audio server missing");
        // Only the take-over's own null sink; the server may be any PULSE_SERVER form.
        ensure!(
            audio_sink.starts_with("mygs_remote_"),
            "user audio must come from a take-over sink"
        );
    } else {
        ensure!(
            audio_server == target.private_audio_server(),
            "native worker requires audio on the same owned media graph"
        );
    }
    Ok(())
}
impl WorkerCapture {
    pub(super) fn start(
        target: &OwnedPipeWireTarget,
        video: &VideoConfig,
        audio_server: &str,
        audio_sink: &str,
        options: CaptureOptions,
    ) -> Result<Self> {
        video.validate()?;
        ensure!(
            video.codec != VideoCodec::Av1 || video.container == mss_media::VideoContainer::Obu,
            "clocked AV1 capture requires OBU temporal units"
        );
        if !options.allow_receive_clock_approximation {
            ensure!(
                !options.video_do_timestamp && !options.audio_do_timestamp,
                "strict common clock forbids receive-time timestamp fallback"
            );
            verify_monotonic_producer(target)?;
        }
        let connection = target.connect()?;
        let spec = connection.worker_spec()?;
        check_audio_server(
            audio_server,
            audio_sink,
            &spec,
            options.user_audio,
            options.allow_receive_clock_approximation,
        )?;
        ensure!(
            !audio_sink.is_empty()
                && audio_sink.len() <= 96
                && audio_sink
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
            "invalid private audio sink"
        );
        let request = Request {
            target: spec,
            fd: connection.fd(),
            video: video.clone(),
            audio_server: audio_server.into(),
            audio_sink: audio_sink.into(),
            video_do_timestamp: options.video_do_timestamp,
            audio_do_timestamp: options.audio_do_timestamp,
            approximate: options.allow_receive_clock_approximation,
            probe: options.raw_video_probe.is_some(),
            gpu: options.gpu,
            audio_channels: options.audio_channels,
            user_audio: options.user_audio,
        };
        let request = serde_json::to_vec(&request)?;
        ensure!(
            request.len() <= MAX_REQUEST,
            "capture worker request exceeded bound"
        );
        let mut command = Command::new(helper_path()?);
        if let Some(value) = amd_low_latency_env(&video.encoder) {
            command.env("AMD_DEBUG", value);
        }
        connection.claim()?;
        connection.configure_child(&mut command);
        parent_death(&mut command);
        let inherit_stderr = std::env::var_os("MYGS_CAPTURE_WORKER_STDERR").is_some();
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if inherit_stderr {
                Stdio::inherit()
            } else {
                Stdio::piped()
            });
        // Not from this (blocking pool) thread: its exit would SIGKILL the worker.
        let mut child =
            mygs_library::spawner::spawn(command).context("start owned native capture worker")?;
        if let Some(stderr) = child.stderr.take() {
            // Read for the whole session so a full pipe never stalls the worker.
            let log = mss_media::session_log_path("capture.log")
                .map(|path| mygs_library::log_file::SessionLog::open(&path, CAPTURE_LOG_BYTES));
            std::thread::spawn(move || {
                if let Some(log) = log {
                    log.drain(stderr);
                } else {
                    let _ = std::io::copy(&mut { stderr }, &mut std::io::sink());
                }
            });
        }
        mss_media::priority::raise_child(Some(child.id()), "capture worker");
        let control = child.stdin.take().context("capture worker control pipe")?;
        let control = Arc::new(std::sync::Mutex::new(Some(control)));
        let key_control = control.clone();
        let mut stdout = child.stdout.take().context("capture worker output pipe")?;
        let state = Arc::new(Shared::default());
        let stopped = Arc::new(AtomicBool::new(false));
        let base = Arc::new(AtomicU64::new(0));
        let (send, packets) = mpsc::channel(CAPTURE_QUEUE_PACKETS);
        let failures = state.clone();
        let stopping = stopped.clone();
        let clock = base.clone();
        let live_bitrate = Arc::new(AtomicU32::new(0));
        let worker_bitrate = live_bitrate.clone();
        let source_hdr = options.source_hdr.clone();
        let va_copied = options.va_copied.clone();
        let pid = child.id();
        let reader = std::thread::spawn(move || {
            let result = (|| -> Result<()> {
                let mut encode_ns = None;
                let mut capture_ns = None;
                let mut present_to_capture_ns = None;
                let mut shed = Shed::default();
                loop {
                    let mut frame = read_frame(&mut stdout)?;
                    if stopping.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    if frame.kind == ERROR {
                        failures.record_coded_failure(
                            frame.pts,
                            format!("capture worker: {}", String::from_utf8_lossy(&frame.data)),
                        );
                        return Ok(());
                    }
                    if frame.kind == VA_MEMORY {
                        if let Some(copied) = &va_copied {
                            copied.store(true, Ordering::Relaxed);
                        }
                        super::log_memory_fallback("va-frame-import");
                        continue;
                    }
                    if frame.kind == LIVE_BITRATE {
                        let max_kbps: u32 = frame.pts.try_into()?;
                        ensure!(
                            (100..=360_000).contains(&max_kbps),
                            "invalid worker bitrate limit"
                        );
                        worker_bitrate.store(max_kbps, Ordering::Release);
                        continue;
                    }
                    if frame.kind == BASE {
                        clock.store(frame.pts, Ordering::Release);
                        continue;
                    }
                    if frame.kind == BACKEND {
                        mygs_library::log::line("video", &backend_line(frame.pts));
                        continue;
                    }
                    if frame.kind == ENCODE_TIME {
                        encode_ns = Some(frame.pts);
                        continue;
                    }
                    if frame.kind == CAPTURE_TIME {
                        capture_ns = Some(frame.pts);
                        continue;
                    }
                    if frame.kind == PRESENT_TO_CAPTURE {
                        present_to_capture_ns = Some(frame.pts);
                        continue;
                    }
                    if matches!(frame.kind, VIDEO | VIDEO_KEYFRAME) {
                        frame.encode_ns = encode_ns.take();
                        frame.capture_ns = capture_ns.take();
                        frame.present_to_capture_ns = present_to_capture_ns.take();
                    }
                    if frame.kind == SOURCE {
                        ensure!(
                            frame.pts <= u64::from(crate::SOURCE_HDR),
                            "invalid source kind"
                        );
                        if let Some(kind) = &source_hdr {
                            kind.store(frame.pts as u8, Ordering::Relaxed);
                        }
                        continue;
                    }
                    let ask_key = |shed: &mut Shed| {
                        if shed.ask_due(Instant::now())
                            && let Ok(mut control) = key_control.lock()
                            && let Some(control) = control.as_mut()
                        {
                            let _ = control.write_all(b"K").and_then(|()| control.flush());
                        }
                    };
                    if !shed.admits(frame.kind) {
                        ask_key(&mut shed);
                        continue;
                    }
                    let kind = frame.kind;
                    // A burst after a worker pause drains in under a millisecond: wait for
                    // room once per stall, then shed, so a slow consumer never ends the stream.
                    let deadline = Instant::now() + shed.wait();
                    let mut frame = Some(frame);
                    while let Some(waiting) = frame.take() {
                        match offer(&send, &failures.queued_bytes, waiting) {
                            Ok(()) => shed.queued(kind),
                            Err(None) => return Ok(()),
                            Err(Some(back))
                                if Instant::now() < deadline
                                    && !stopping.load(Ordering::Acquire) =>
                            {
                                std::thread::sleep(Duration::from_millis(1));
                                frame = Some(back);
                            }
                            Err(Some(_)) => {
                                shed.dropped(kind);
                                ask_key(&mut shed);
                            }
                        }
                    }
                }
            })();
            if !stopping.load(Ordering::Acquire)
                && let Err(error) = result
            {
                let exit = worker_exit(pid, Duration::from_secs(1));
                failures.fail(format!("capture worker transport: {error:#} ({exit})"));
            }
        });
        let mut capture = Self {
            child,
            control,
            reader: Some(reader),
            packets,
            state,
            stopped,
            base,
            live_bitrate,
            target_kbps: Arc::new(AtomicU32::new(video.bitrate_kbps)),
            observer: options.raw_video_probe,
            recovery: None,
            guard: None,
            _connection: connection.clone(),
        };
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, capture.child.id(), 0) } as i32;
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let process = unsafe { OwnedFd::from_raw_fd(fd) };
        let failures = capture.state.clone();
        capture.guard = Some(connection.watch_loss(move |error| {
            failures.record_error(error); // observable before the helper can block in NULL
            unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    process.as_raw_fd(),
                    libc::SIGKILL,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                );
            }
        })?);
        {
            let mut guard = capture
                .control
                .lock()
                .map_err(|_| anyhow::anyhow!("worker control poisoned"))?;
            let control = guard.as_mut().unwrap();
            control.write_all(&(request.len() as u32).to_le_bytes())?;
            control.write_all(&request)?;
            control.flush()?;
        }
        Ok(capture)
    }
    pub(super) async fn recv(&mut self) -> Result<Option<CapturePacket>> {
        loop {
            if self.stopped.load(Ordering::Acquire) {
                return Ok(None);
            }
            self.check()?;
            tokio::select! {
                frame=self.packets.recv()=>{
                    let frame=received_frame(frame, &self.state)?;
                    self.check_target()?;
                    if frame.kind==PROBE {
                        let mean=f64::from_le_bytes(frame.data.as_slice().try_into().unwrap());
                        ensure!(mean.is_finite(),"invalid worker raw-frame observation");
                        if let Some(observer)=&self.observer {observer(frame.pts,mean);}continue;
                    }
                    if frame.kind==RECOVERY {
                        self.recovery=Some((frame.pts,u64::from_le_bytes(frame.data.as_slice().try_into().unwrap())));continue;
                    }
                    let recovery_after=self.recovery.take().filter(|(pts,_)|*pts==frame.pts&&frame.kind==VIDEO).map(|(_,after)|after);
                    return Ok(Some(CapturePacket{kind:if frame.kind==AUDIO{CaptureKind::Audio}else{CaptureKind::Video},keyframe:frame.kind==VIDEO_KEYFRAME,recovery_after,pts_ns:frame.pts,payload:frame.data,encode_ns:frame.encode_ns,capture_ns:frame.capture_ns,present_to_capture_ns:frame.present_to_capture_ns}));
                },
                _=tokio::time::sleep(Duration::from_millis(5))=>{}
            }
        }
    }
    pub(super) fn check(&self) -> Result<()> {
        self.state.check()?;
        self.check_target()
    }
    fn check_target(&self) -> Result<()> {
        if let Some(guard) = &self.guard {
            guard.check()?;
        }
        self._connection.target().check_alive()
    }
    pub(super) fn clock_base_time_ns(&self) -> Option<u64> {
        let base = self.base.load(Ordering::Acquire);
        (base != 0).then_some(base)
    }
    pub(super) fn bitrate_control(&self) -> Option<BitrateControl> {
        let max_kbps = self.live_bitrate.load(Ordering::Acquire);
        if max_kbps == 0 {
            return None;
        }
        let control = self.control.clone();
        let target = self.target_kbps.clone();
        Some(BitrateControl {
            max_kbps,
            target_kbps: target.clone(),
            apply: Arc::new(move |kbps| {
                let mut guard = control
                    .lock()
                    .map_err(|_| anyhow::anyhow!("worker control poisoned"))?;
                let writer = guard.as_mut().context("worker control closed")?;
                let mut command = [b'B'; 5];
                command[1..].copy_from_slice(&kbps.to_le_bytes());
                writer.write_all(&command)?;
                writer.flush()?;
                target.store(kbps, Ordering::Relaxed);
                Ok(())
            }),
        })
    }
    pub(super) fn keyframe_requester(&self) -> KeyframeRequester {
        let control = self.control.clone();
        let lost_control = control.clone();
        KeyframeRequester::new(move || {
            let mut guard = control
                .lock()
                .map_err(|_| anyhow::anyhow!("worker control poisoned"))?;
            if let Some(control) = guard.as_mut() {
                control.write_all(b"K")?;
                control.flush()?;
            }
            Ok(())
        })
        .with_lost_after(move |after| {
            let mut guard = lost_control
                .lock()
                .map_err(|_| anyhow::anyhow!("worker control poisoned"))?;
            if let Some(control) = guard.as_mut() {
                let mut command = [b'I'; 9];
                command[1..].copy_from_slice(&after.to_le_bytes());
                control.write_all(&command)?;
                control.flush()?;
            }
            Ok(())
        })
    }
    pub(super) fn stop(&mut self) -> Result<()> {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        // This is a stop deadline, never a deadline for a healthy first frame.
        if let Some(mut control) = self.control.lock().ok().and_then(|mut c| c.take()) {
            let _ = control.write_all(b"S");
        }
        let deadline = Instant::now() + Duration::from_millis(1600);
        loop {
            if self.child.try_wait()?.is_some() {
                break;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                self.child.wait()?;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.guard.take();
        if let Some(reader) = self.reader.take() {
            reader
                .join()
                .map_err(|_| anyhow::anyhow!("capture worker reader panicked"))?;
        }
        self.packets.close();
        while let Ok(frame) = self.packets.try_recv() {
            self.state
                .queued_bytes
                .fetch_sub(frame.data.len(), Ordering::AcqRel);
        }
        Ok(())
    }
}
impl Drop for WorkerCapture {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Entry point for the sibling capture-station executable. Requests arrive
/// only on an owned pipe; there is no CLI source lookup or default-graph path.
#[doc(hidden)]
pub fn run_capture_worker() -> Result<()> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some(crate::mode_probe::PROBE_ARGUMENT) {
        let json = args.next().unwrap_or_default();
        let gpu_only = args.next().as_deref() == Some(crate::mode_probe::PROBE_GPU);
        crate::mode_probe::run_probe_child(&json, gpu_only);
    }
    let result = (|| -> Result<()> {
        let mut stdin = std::io::stdin().lock();
        let mut length = [0u8; 4];
        stdin.read_exact(&mut length)?;
        let length = u32::from_le_bytes(length) as usize;
        ensure!(
            length > 0 && length <= MAX_REQUEST,
            "invalid worker request size"
        );
        let mut bytes = vec![0; length];
        stdin.read_exact(&mut bytes)?;
        drop(stdin);
        let request: Request = serde_json::from_slice(&bytes)?;
        check_audio_server(
            &request.audio_server,
            &request.audio_sink,
            &request.target,
            request.user_audio,
            request.approximate,
        )?;
        let connection = request.target.receive(request.fd)?;
        let source = VideoSource::OwnedPipeWire {
            target: connection.target().clone(),
        };
        let (stop_send, mut stop_recv) = mpsc::channel::<()>(1);
        // None asks for an IDR; Some(pts) reports the frames after it lost.
        let (key_send, mut key_recv) = mpsc::channel::<Option<u64>>(4);
        let (bitrate_tx, mut bitrate_rx) = tokio::sync::watch::channel(0u32);
        std::thread::spawn(move || {
            let mut input = std::io::stdin().lock();
            let mut byte = [0u8];
            loop {
                match input.read(&mut byte) {
                    Ok(1) if byte[0] == b'B' => {
                        let mut bytes = [0; 4];
                        if input.read_exact(&mut bytes).is_err() {
                            break;
                        }
                        bitrate_tx.send_replace(u32::from_le_bytes(bytes));
                    }
                    Ok(1) if byte[0] == b'K' => {
                        let _ = key_send.try_send(None);
                    }
                    Ok(1) if byte[0] == b'I' => {
                        let mut bytes = [0; 8];
                        if input.read_exact(&mut bytes).is_err() {
                            break;
                        }
                        let _ = key_send.try_send(Some(u64::from_le_bytes(bytes)));
                    }
                    _ => break,
                }
            }
            let _ = stop_send.blocking_send(());
        });
        let (probe_send, mut probes) = mpsc::channel::<(u64, f64)>(CAPTURE_QUEUE_PACKETS);
        let probe_error = Arc::new(AtomicBool::new(false));
        let overflow = probe_error.clone();
        let source_kind = Arc::new(std::sync::atomic::AtomicU8::new(crate::SOURCE_UNKNOWN));
        let options = CaptureOptions {
            video_do_timestamp: request.video_do_timestamp,
            audio_do_timestamp: request.audio_do_timestamp,
            audio_channels: request.audio_channels,
            allow_receive_clock_approximation: request.approximate,
            user_audio: request.user_audio,
            desktop: None,
            gpu: request.gpu,
            source_hdr: Some(source_kind.clone()),
            va_copied: None,
            raw_video_probe: request.probe.then(|| {
                Arc::new(move |pts, mean| {
                    if probe_send.try_send((pts, mean)).is_err() {
                        overflow.store(true, Ordering::Release);
                    }
                }) as Arc<dyn Fn(u64, f64) + Send + Sync>
            }),
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async move {
                let mut capture = InProcessCapture::start_with_connection(
                    &source, &request.video, &request.audio_server, &request.audio_sink,
                    options, Some(connection),
                )?;
                let mut stdout = std::io::stdout().lock();
                let bitrate = capture.bitrate_control.clone();
                if let Some(control) = &bitrate {
                    write_frame(&mut stdout, LIVE_BITRATE, u64::from(control.max_kbps()), &[])?;
                }
                if let Some(base) = capture.clock_base_time_ns() {
                    write_frame(&mut stdout, BASE, base, &[])?;
                }
                let backend = backend_tag(capture.direct_backend, capture.external.is_some());
                write_frame(&mut stdout, BACKEND, backend, &[])?;
                let mut sent_kind = crate::SOURCE_UNKNOWN;
                let mut reported_va_copy = false;
                let outcome = loop {
                    if probe_error.load(Ordering::Acquire) {
                        break Err(anyhow::anyhow!("worker observation queue overflow"));
                    }
                    while let Ok((pts, mean)) = probes.try_recv() {
                        write_frame(&mut stdout, PROBE, pts, &mean.to_le_bytes())?;
                    }
                    if !reported_va_copy && capture.state.va_copied.load(Ordering::Relaxed) {
                        write_frame(&mut stdout, VA_MEMORY, 0, &[])?;
                        reported_va_copy = true;
                    }
                    let kind = source_kind.load(Ordering::Relaxed);
                    if kind != sent_kind {
                        sent_kind = kind;
                        write_frame(&mut stdout, SOURCE, u64::from(kind), &[])?;
                    }
                    tokio::select! {
                        _ = stop_recv.recv() => break Ok(()),
                        Ok(()) = bitrate_rx.changed() => {
                            let kbps = *bitrate_rx.borrow_and_update();
                            // A refused target keeps the stream at the rate the encoder has.
                            if let Err(error) = bitrate.as_ref().context("worker encoder has fixed bitrate").and_then(|c| c.set(kbps)) {
                                eprintln!("live video bitrate {kbps} kbps refused: {error:#}");
                            }
                        },
                        Some(lost) = key_recv.recv() => {
                            if let Some(requester) = capture.keyframe_requester() {
                                let _ = match lost {
                                    Some(after) => requester.lost_after(after),
                                    None => requester.request(),
                                };
                            }
                        },
                        packet = capture.recv() => {
                            match packet.and_then(|p|p.context("native capture ended")) {
                                Ok(packet) => {
                                    for (kind, ns) in [
                                        (ENCODE_TIME, packet.encode_ns),
                                        (CAPTURE_TIME, packet.capture_ns),
                                        (PRESENT_TO_CAPTURE, packet.present_to_capture_ns),
                                    ] {
                                        if let Some(ns) = ns {
                                            write_frame(&mut stdout, kind, ns, &[])?;
                                        }
                                    }
                                    if let Some(after) = packet.recovery_after {
                                        write_frame(&mut stdout, RECOVERY, packet.pts_ns, &after.to_le_bytes())?;
                                    }
                                    write_frame(&mut stdout,
                                    match (packet.kind, packet.keyframe) {
                                        (CaptureKind::Video, true) => VIDEO_KEYFRAME,
                                        (CaptureKind::Video, false) => VIDEO,
                                        (CaptureKind::Audio, _) => AUDIO,
                                    },
                                    packet.pts_ns, &packet.payload)?
                                },
                                Err(error) => break Err(error),
                            }
                        }
                    }
                };
                // Report failure before any plugin-local NULL wait. The parent
                // can then stop/kill this process without retaining its pipeline.
                if let Err(error) = &outcome { write_error(&mut stdout, error); }
                let stopped = capture.stop();
                outcome.and(stopped)
            })
    })();
    if let Err(error) = &result {
        write_error(&mut std::io::stdout().lock(), error);
    }
    match &result {
        Ok(()) => eprintln!("capture worker exit: stopped"),
        Err(error) => eprintln!("capture worker exit: {error:#}"),
    }
    result
}

/// How the worker ended, without reaping it (`stop` still waits for it). Its output closing
/// mid-frame means it died; a kill leaves no error frame, so this is the only trace of why.
fn worker_exit(pid: u32, wait: Duration) -> String {
    let deadline = Instant::now() + wait;
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        if unsafe { libc::waitid(libc::P_PID, pid, &mut info, flags) } != 0 {
            return "worker exit unknown".into();
        }
        if unsafe { info.si_pid() } != 0 {
            let status = unsafe { info.si_status() };
            return match info.si_code {
                libc::CLD_EXITED => format!("worker exited with code {status}"),
                _ => format!("worker killed by signal {status}"),
            };
        }
        if Instant::now() >= deadline {
            return "worker still running".into();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn received_frame(frame: Option<Frame>, state: &Shared) -> Result<Frame> {
    if let Some(frame) = &frame {
        state
            .queued_bytes
            .fetch_sub(frame.data.len(), Ordering::AcqRel);
    }
    // The reader records its failure before dropping the packet sender.
    state.check()?;
    frame.context("native capture worker ended")
}

fn write_error(writer: &mut impl Write, error: &anyhow::Error) {
    let message = format!("{error:#}");
    let mut end = message.len().min(MAX_ERROR);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    let reason = super::capture_error_code(error);
    let _ = write_frame(writer, ERROR, reason, &message.as_bytes()[..end]);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_killed_worker_is_named_without_being_reaped() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "kill -9 $$"])
            .spawn()
            .unwrap();
        let exit = worker_exit(child.id(), Duration::from_secs(5));
        assert_eq!(exit, "worker killed by signal 9");
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(
            child.wait().unwrap().signal(),
            Some(9),
            "stop still reaps it"
        );
        let mut done = Command::new("/bin/sh")
            .args(["-c", "exit 3"])
            .spawn()
            .unwrap();
        assert_eq!(
            worker_exit(done.id(), Duration::from_secs(5)),
            "worker exited with code 3"
        );
        done.wait().unwrap();
    }
    #[test]
    fn worker_requests_without_a_capture_flag_keep_gpu_frames() {
        let process = serde_json::json!({"pid":1,"birth":1});
        let mut request = serde_json::json!({
            "target": {
                "remote": "fixture", "runtime": "/run/fixture", "cookie": 1,
                "daemon": process, "policy": process, "supervisor": process, "producer": process,
                "node": {"node_id":1,"serial":1,"owner_id":1,"owner_serial":1,"pid":1}
            },
            "fd": 1, "video": VideoConfig::default(), "audio_server": "fixture", "audio_sink": "fixture",
            "video_do_timestamp": false, "audio_do_timestamp": false, "approximate": false,
            "probe": false
        });
        assert!(
            serde_json::from_value::<Request>(request.clone())
                .unwrap()
                .gpu
        );
        request["gpu"] = false.into();
        assert!(!serde_json::from_value::<Request>(request).unwrap().gpu);
    }

    #[test]
    fn only_a_local_take_over_captures_audio_outside_the_owned_graph() {
        let process = serde_json::json!({"pid":1,"birth":1});
        let request: Request = serde_json::from_value(serde_json::json!({
            "target": {
                "remote": "fixture", "runtime": "/run/fixture", "cookie": 1,
                "daemon": process, "policy": process, "supervisor": process, "producer": process,
                "node": {"node_id":1,"serial":1,"owner_id":1,"owner_serial":1,"pid":1}
            },
            "fd": 1, "video": VideoConfig::default(), "audio_server": "fixture", "audio_sink": "fixture",
            "video_do_timestamp": false, "audio_do_timestamp": false, "approximate": false,
            "probe": false
        }))
        .unwrap();
        // An older request has no flag: the strict rule applies.
        assert!(!request.user_audio);
        let target = &request.target;
        let private = "unix:/run/fixture/pulse/native";
        let user = "unix:/run/user/1000/pulse/native";
        let sink = "mygs_remote_100_0";
        assert!(check_audio_server(private, sink, target, false, false).is_ok());
        assert!(check_audio_server(private, sink, target, false, true).is_ok());
        assert!(check_audio_server(user, sink, target, false, false).is_err());
        assert!(check_audio_server(user, sink, target, false, true).is_err());
        assert!(check_audio_server(user, sink, target, true, false).is_err());
        assert!(check_audio_server("", sink, target, true, true).is_err());
        assert!(check_audio_server(user, "alsa_output", target, true, true).is_err());
        assert!(check_audio_server(user, sink, target, true, true).is_ok());
    }

    #[test]
    fn worker_error_frames_preserve_typed_gpu_failures() {
        for reason in [
            super::super::GpuFailureReason::BridgeOpen,
            super::super::GpuFailureReason::FrameImport,
            super::super::GpuFailureReason::EncoderOpen,
        ] {
            let mut encoded = Vec::new();
            write_error(&mut encoded, &reason.error("fixture"));
            let frame = read_frame(&mut encoded.as_slice()).unwrap();
            assert_eq!(
                super::super::GpuFailureReason::from_worker(frame.pts),
                Some(reason)
            );
        }
        let mut encoded = Vec::new();
        write_error(&mut encoded, &anyhow::anyhow!("no first picture"));
        let frame = read_frame(&mut encoded.as_slice()).unwrap();
        assert!(super::super::GpuFailureReason::from_worker(frame.pts).is_none());
    }

    #[test]
    fn worker_error_frames_preserve_owned_video_loss() {
        let error = mss_media::OwnedVideoUnavailable("link lost".into());
        let mut encoded = Vec::new();
        write_error(&mut encoded, &anyhow::Error::new(error).context("startup"));
        let frame = read_frame(&mut encoded.as_slice()).unwrap();
        let state = Shared::default();
        state.record_coded_failure(frame.pts, String::from_utf8_lossy(&frame.data));
        let error = state.check().unwrap_err();
        assert!(error.is::<mss_media::OwnedVideoUnavailable>());
        assert_eq!(error.to_string(), "startup: link lost");
    }

    #[tokio::test]
    async fn worker_channel_close_preserves_gpu_failure() {
        let state = Shared::default();
        let (send, mut packets) = mpsc::channel(1);
        let reason = super::super::GpuFailureReason::FrameImport;
        assert!(state.check().is_ok());

        // The reader receives an error frame and exits while recv is waiting.
        let mut encoded = Vec::new();
        write_error(&mut encoded, &reason.error("fixture"));
        let failure = read_frame(&mut encoded.as_slice()).unwrap();
        state.record_coded_failure(failure.pts, String::from_utf8_lossy(&failure.data));
        drop(send);
        let error = received_frame(packets.recv().await, &state).err().unwrap();
        assert_eq!(
            error
                .downcast_ref::<super::super::GpuFailure>()
                .map(|failure| failure.reason),
            Some(reason)
        );
    }

    #[test]
    fn framing_preserves_exact_pts_and_access_unit_bytes() {
        let payload = [0, 0, 0, 1, 0x65, 0xff, 0x80];
        let pts = 1_234_567_890_123;
        let mut encoded = Vec::new();
        write_frame(&mut encoded, VIDEO, pts, &payload).unwrap();
        let frame = read_frame(&mut encoded.as_slice()).unwrap();
        assert_eq!(frame.kind, VIDEO);
        assert_eq!(frame.pts, pts);
        assert_eq!(frame.data, payload);
    }
    #[test]
    fn present_time_frames_carry_their_value_in_pts_and_no_data() {
        for kind in [CAPTURE_TIME, PRESENT_TO_CAPTURE] {
            let mut encoded = Vec::new();
            write_frame(&mut encoded, kind, 3_250_000, &[]).unwrap();
            let frame = read_frame(&mut encoded.as_slice()).unwrap();
            assert_eq!((frame.kind, frame.pts), (kind, 3_250_000));
            let mut encoded = Vec::new();
            write_frame(&mut encoded, kind, 1, &[0; 8]).unwrap();
            assert!(read_frame(&mut encoded.as_slice()).is_err());
        }
    }
    fn frame(kind: u8, bytes: usize) -> Frame {
        Frame {
            kind,
            pts: 0,
            data: vec![0; bytes],
            encode_ns: None,
            capture_ns: None,
            present_to_capture_ns: None,
        }
    }
    #[test]
    fn a_full_queue_hands_the_frame_back_and_keeps_the_byte_count() {
        let (send, mut packets) = mpsc::channel(1);
        let bytes = std::sync::atomic::AtomicUsize::new(0);
        assert!(offer(&send, &bytes, frame(VIDEO, 10)).is_ok());
        let back = offer(&send, &bytes, frame(AUDIO, 20)).unwrap_err().unwrap();
        assert_eq!((back.kind, bytes.load(Ordering::Acquire)), (AUDIO, 10));
        // The byte bound alone refuses too.
        let _ = packets.try_recv();
        bytes.store(MAX_QUEUED_BYTES, Ordering::Release);
        assert!(offer(&send, &bytes, frame(AUDIO, 1)).unwrap_err().is_some());
        bytes.store(0, Ordering::Release);
        drop(packets);
        assert!(offer(&send, &bytes, frame(AUDIO, 1)).unwrap_err().is_none());
        assert_eq!(bytes.load(Ordering::Acquire), 0);
    }
    #[test]
    fn shedding_drops_video_up_to_the_next_key_frame_and_asks_for_one() {
        let mut shed = Shed::default();
        let start = Instant::now();
        assert_eq!(shed.wait(), Shed::WAIT);
        // Dropped audio breaks nothing and asks for nothing.
        shed.dropped(AUDIO);
        assert!(!shed.ask_due(start) && shed.admits(VIDEO));
        // After a full wait later frames are shed at once, until one is queued again.
        assert_eq!(shed.wait(), Duration::ZERO);
        shed.dropped(VIDEO);
        assert!(shed.ask_due(start));
        assert!(!shed.ask_due(start + Duration::from_millis(100)));
        assert!(shed.ask_due(start + Shed::ASK_EVERY));
        assert!(!shed.admits(VIDEO) && shed.admits(AUDIO) && shed.admits(VIDEO_KEYFRAME));
        shed.queued(AUDIO);
        assert!(!shed.admits(VIDEO) && shed.wait() == Shed::WAIT);
        // Audio queued between drops keeps the episode: its line is not logged again.
        assert!(shed.logged);
        // A key frame that found no room is asked for again.
        shed.dropped(VIDEO_KEYFRAME);
        assert!(!shed.admits(VIDEO));
        shed.queued(VIDEO_KEYFRAME);
        assert!(shed.admits(VIDEO) && !shed.ask_due(start + Duration::from_secs(9)));
        assert!(!shed.logged);
    }
    #[test]
    fn the_host_log_names_the_encoder_backend() {
        assert_eq!(
            backend_line(backend_tag(None, false)),
            "encoder backend: GStreamer element"
        );
        assert_eq!(
            backend_line(backend_tag(None, true)),
            "encoder backend: FFmpeg"
        );
        assert_eq!(backend_tag(Some((0, false)), false), 2);
        assert_eq!(backend_tag(Some((2, true)), false), 5);
        assert_eq!(
            backend_line(5),
            "encoder backend: NVENC direct, 2 engine(s), split-frame on"
        );
        assert_eq!(
            backend_line(2),
            "encoder backend: NVENC direct, 1 engine(s), split-frame off"
        );
    }
    #[test]
    fn malformed_worker_header_rejects_before_payload_read() {
        for (kind, size) in [
            (VIDEO, MAX_CAPTURE_PAYLOAD + 1),
            (AUDIO, 959),
            (PROBE, 7),
            (BASE, 1),
            (ERROR, MAX_ERROR + 1),
            (255, 1),
        ] {
            let mut header = vec![kind];
            header.extend_from_slice(&0u64.to_le_bytes());
            header.extend_from_slice(&(size as u32).to_le_bytes());
            let error = read_frame(&mut header.as_slice())
                .err()
                .unwrap()
                .to_string();
            assert_eq!(error, "invalid capture worker frame");
        }
    }
}
