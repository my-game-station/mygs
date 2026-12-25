//! Processes this app starts: the receiver for streamed play and the owned host.
use super::*;

/// Query SDL outside the GTK process so fractional scaling uses the output's
/// buffer dimensions. The Tauri monitor geometry is a fallback for older receivers.
/// `screen` is the `streaming.monitor` choice, which wins over the app window's display.
pub(super) async fn desktop_mode(
    monitor: Option<([i32; 2], [u32; 2])>,
    screen: Option<&str>,
) -> Option<[u32; 2]> {
    if let Ok(receiver) = executable(mygs_library::programs::CLIENT) {
        let mut command = tokio::process::Command::new(receiver);
        command.arg("--display-mode").kill_on_drop(true);
        for (name, _) in crate::webview_gpu::not_for_children() {
            command.env_remove(name);
        }
        if let Some(screen) = screen {
            command.args(["--monitor", screen]);
        } else if let Some(([x, y], _)) = monitor {
            command.args([x.to_string(), y.to_string()]);
        }
        if let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(2), command.output()).await
            && output.status.success()
            && let Ok(mode) = serde_json::from_slice(&output.stdout)
        {
            return Some(mode);
        }
    }
    monitor.map(|(_, size)| size)
}

/// Whether a launch asks for this display's own size: Current display, or a game's own
/// Follow the game (`auto`), which starts at this display's size and follows.
pub(super) fn asks_current_display(options: &Value) -> bool {
    options["currentResolution"] == true
        || options["followGame"] == true
        || matches!(options["resolution"].as_str(), Some("current" | "auto"))
        || !options["width"].is_u64()
        || !options["height"].is_u64()
}

/// Resolve the playing window's current display before either launch path.
pub(super) fn apply_current_display(options: &mut Value, current: Option<[u32; 2]>) {
    let explicit_current = options["currentResolution"] == true
        || options["followGame"] == true
        || matches!(options["resolution"].as_str(), Some("current" | "auto"));
    let follow = options["followGame"] == true || options["resolution"] == "auto";
    let Some(options) = options.as_object_mut() else {
        return;
    };
    // The launch asks the host to follow the game, so it survives the size below.
    if follow {
        options.insert("followGame".into(), json!(true));
    }
    options.remove("currentResolution");
    options.remove("resolution");
    // A size that is not a number (a value written as `auto`) is this display's too.
    for key in ["width", "height"] {
        if options.get(key).is_some_and(|value| !value.is_u64()) {
            options.insert(key.into(), Value::Null);
        }
    }
    if explicit_current {
        options.remove("width");
        options.remove("height");
    }
    let mode = current.and_then(|size| mss_transport::display::closest_resolution(size, []));
    if let Some([width, height]) = mode {
        for (key, dimension) in [("width", width), ("height", height)] {
            let entry = options.entry(key).or_insert(Value::Null);
            if entry.is_null() {
                *entry = json!(dimension);
            }
        }
    }
}

pub(super) fn local_launch_request(game: &str, options: &Value) -> Result<Value> {
    ensure!(
        !game.is_empty() && game.len() <= 512 && !game.chars().any(char::is_control),
        "invalid game ID"
    );
    let mut target = serde_json::Map::new();
    let fps = super::registry_default("display.fps")
        .as_u64()
        .unwrap_or(60);
    for (key, default, low, high) in [
        ("width", 1920, 64, 8192),
        ("height", 1080, 64, 8192),
        ("fps", fps, 30, 360),
    ] {
        let value = options
            .get(key)
            .filter(|v| !v.is_null())
            .map_or(Ok(default), |v| {
                v.as_u64().with_context(|| format!("invalid {key}"))
            })?;
        ensure!((low..=high).contains(&value), "{key} is out of range");
        ensure!(key == "fps" || value % 2 == 0, "{key} must be even");
        target.insert(key.into(), json!(value));
    }
    if let Some(value) = options.get("refreshRate").filter(|value| !value.is_null()) {
        let refresh = value
            .as_u64()
            .filter(|v| (30..=360).contains(v))
            .context("invalid refreshRate")?;
        target.insert("refresh_rate".into(), json!(refresh));
    }
    if let Some(value) = options.get("vrr") {
        target.insert(
            "vrr".into(),
            json!(value.as_bool().context("vrr must be boolean")?),
        );
    }
    if let Some(value) = options.get("aspect") {
        let aspect = value.as_str().context("aspect must be text")?;
        ensure!(
            ["fit", "fill", "stretch"].contains(&aspect),
            "invalid stream aspect mode"
        );
        target.insert("aspect".into(), json!(aspect));
    }
    // One window choice for streams and local play: a local game is full screen unless
    // the user picked Windowed. Hide cursor is the user's choice. HDR is not sent: the host
    // fixes it to off until the stream carries HDR.
    let windowed = options.get("windowed").map_or(Ok(false), |value| {
        value.as_bool().context("windowed must be boolean")
    })?;
    target.insert("fullscreen".into(), json!(!windowed));
    if let Some(value) = options.get("hideCursor") {
        target.insert(
            "hide_cursor".into(),
            json!(value.as_bool().context("hideCursor must be boolean")?),
        );
    }
    Ok(json!({"game":game,"stream_target":target}))
}

/// `myclient HOST:PORT launch|resume ...`; the keys go over stdin (`group::receiver_bootstrap`).
pub(super) fn receiver_args(
    address: &str,
    game: &str,
    resume: bool,
    o: &Value,
) -> Result<Vec<String>> {
    let mut args = vec![address.to_owned()];
    args.extend(receiver_play_args(game, resume, o)?);
    Ok(args)
}

/// `myclient ... watch --play`: the stream of the game running there, with no input.
pub(super) fn receiver_watch_args(address: &str, o: &Value) -> Result<Vec<String>> {
    let mut args = receiver_args(address, "watch", true, o)?;
    args[1] = "watch".into();
    Ok(args)
}

/// The delivery choices that are no longer settings, as the
/// receiver options they were. Sent on every launch with these values, so a stored older
/// value is never read and an older host gets the same request as before.
fn fixed_options(o: &Value) -> Value {
    let mut o = o.clone();
    let late_window = mygs_library::settings_registry::late_window_ms(
        o["latency"].as_str().unwrap_or("balanced"),
    );
    if let Some(options) = o.as_object_mut() {
        // Controller shortcuts are two chords now; the old switch is not read.
        options.remove("padCombos");
        for (key, value) in [
            ("videoTransport", json!("udp")),
            ("fecScheme", json!("auto")),
            ("lossRecovery", json!("request")),
            ("frameCap", json!("single")),
            ("packetSize", json!("standard")),
            ("mediaEncryption", json!("auto")),
            ("videoDecoder", json!("auto")),
            ("pacing", json!(true)),
            ("earlyLoss", json!(true)),
            ("audioFec", json!(true)),
            ("backgroundPads", json!(true)),
            ("lateWindowMs", json!(late_window)),
        ] {
            options.insert(key.into(), value);
        }
    }
    o
}

fn receiver_play_args(game: &str, resume: bool, o: &Value) -> Result<Vec<String>> {
    let o = &fixed_options(o);
    ensure!(
        !game.is_empty() && game.len() <= 512 && !game.chars().any(char::is_control),
        "invalid game ID"
    );
    let mut a = vec![if resume {
        "resume".into()
    } else {
        "launch".into()
    }];
    if !resume {
        a.push(game.into())
    }
    a.push("--play".into());
    for (key, flag, min, max) in [
        ("width", "--width", 64, 8192),
        ("height", "--height", 64, 8192),
        ("fps", "--fps", 30, 360),
        ("bitrateKbps", "--bitrate", 1000, 360000),
        ("maxBitrateMbps", "--max-bitrate", 1, 360),
        ("lateWindowMs", "--late-window", 20, 200),
    ] {
        if let Some(v) = o
            .get(key)
            .filter(|v| !v.is_null() || !matches!(key, "width" | "height"))
        {
            let n = v.as_u64().with_context(|| format!("invalid {key}"))?;
            // 0 is Automatic for both: nothing is asked.
            if matches!(key, "bitrateKbps" | "maxBitrateMbps") && n == 0 {
                continue;
            }
            ensure!((min..=max).contains(&n), "{key} is out of range");
            ensure!(
                !matches!(key, "width" | "height") || n % 2 == 0,
                "{key} must be even"
            );
            let outbound = if key == "fps" { n.min(240) } else { n };
            a.extend([flag.into(), outbound.to_string()]);
        }
    }
    for (key, flag, allowed) in [
        (
            "videoCodec",
            "--codec",
            &["auto", "h264", "hevc", "av1"][..],
        ),
        ("audioCodec", "--audio-codec", &["opus", "pcm", "dolby"][..]),
        (
            "audioChannels",
            "--audio-channels",
            &["stereo", "5.1", "7.1"][..],
        ),
        ("latency", "--latency", &["low", "balanced", "quality"][..]),
        ("videoTransport", "--video-transport", &["udp", "quic"][..]),
        ("fecScheme", "--fec-scheme", &["auto", "xor"][..]),
        (
            "lossRecovery",
            "--loss-recovery",
            &["request", "wait", "invalidate", "intra_refresh"][..],
        ),
        ("frameCap", "--frame-cap", &["single", "off"][..]),
        ("chroma", "--chroma", &["420", "444"][..]),
        (
            "packetSize",
            "--packet-size",
            &["standard", "auto", "1100", "1000"][..],
        ),
        (
            "mediaEncryption",
            "--media-encryption",
            &["auto", "on", "off"][..],
        ),
        ("audioFrame", "--audio-frame", &["5", "10"][..]),
        ("wifiGuard", "--wifi-guard", &["auto", "off"][..]),
        (
            "videoDecoder",
            "--decoder",
            &["auto", "software", "hardware"][..],
        ),
        ("zeroCopy", "--zero-copy", &["off", "auto"][..]),
        ("vsync", "--vsync", &["auto", "on", "off"][..]),
        ("aspect", "--aspect", &["fit", "fill", "stretch"][..]),
    ] {
        if let Some(v) = o.get(key) {
            let s = v.as_str().context("option must be text")?;
            ensure!(allowed.contains(&s), "invalid {key}");
            // Dolby Digital is an Android TV output; this device plays it as Opus.
            let s = if key == "audioCodec" && s == "dolby" {
                "opus"
            } else {
                s
            };
            a.extend([flag.into(), s.into()]);
        }
    }
    if o["followGame"] == true {
        a.extend(["--follow-game".into(), "on".into()]);
    }
    for (key, flag) in [
        ("showHost", "--show-host"),
        ("hostAudio", "--host-audio"),
        ("hdr", "--hdr"),
        ("pacing", "--pacing"),
        ("adaptiveSync", "--adaptive-sync"),
        ("earlyLoss", "--early-loss"),
        ("audioFec", "--audio-fec"),
        ("streamAudio", "--audio"),
        ("statsOverlay", "--stats-overlay"),
        ("swapFaceButtons", "--swap-face-buttons"),
        ("swapMouseButtons", "--swap-mouse-buttons"),
        ("reverseScroll", "--reverse-scroll"),
        ("padCombos", "--pad-combos"),
        ("backgroundPads", "--background-pads"),
        ("muteUnfocused", "--mute-unfocused"),
        ("microphone", "--microphone"),
    ] {
        if let Some(value) = o.get(key) {
            let enabled = value
                .as_bool()
                .with_context(|| format!("{key} must be boolean"))?;
            a.extend([
                flag.into(),
                if enabled { "on".into() } else { "off".into() },
            ]);
        }
    }
    for (key, flag, setting) in [
        ("padLeave", "--pad-leave", "streaming.pad_leave"),
        ("padStats", "--pad-stats", "streaming.pad_stats"),
        ("monitor", "--monitor", "streaming.monitor"),
        (
            "systemKeys",
            "--system-keys",
            "streaming.capture_system_keys",
        ),
        ("quitShortcut", "--quit-shortcut", "streaming.quit_shortcut"),
        (
            "releaseShortcut",
            "--release-shortcut",
            "streaming.release_shortcut",
        ),
    ] {
        if let Some(value) = o.get(key) {
            let value = mygs_library::settings_registry::find(setting)
                .and_then(|definition| definition.check(value))
                .with_context(|| format!("invalid {key}"))?;
            a.extend([
                flag.into(),
                value.as_str().context("option must be text")?.into(),
            ]);
        }
    }
    if let Some(value) = o.get("fec") {
        let fec = mygs_library::settings_registry::find("streaming.fec")
            .and_then(|definition| definition.check(value))
            .context("invalid fec")?;
        a.extend(["--fec".into(), fec.as_str().unwrap().into()]);
    }
    if let Some(v) = o.get("windowed")
        && v.as_bool().context("windowed must be boolean")?
    {
        a.push("--windowed".into())
    }
    if let Some(v) = o.get("controller") {
        let s = v.as_str().context("invalid controller")?;
        if !s.is_empty() && s != "@auto" {
            ensure!(
                s.strip_prefix("/dev/input/event")
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())),
                "invalid controller path"
            );
            a.extend(["--input".into(), s.into()]);
        }
    }
    Ok(a)
}
/// `MyGS resolution: {"mode":..,"game":[w,h]|null,"stream":[w,h]}`, checked and rebuilt.
fn resolution_line(text: &str) -> Option<Value> {
    #[derive(Deserialize)]
    struct Line {
        mode: String,
        game: Option<[u32; 2]>,
        stream: [u32; 2],
    }
    let line: Line = serde_json::from_str(text).ok()?;
    let size = |[w, h]: [u32; 2]| (1..=16384).contains(&w) && (1..=16384).contains(&h);
    (["auto", "fixed", "settings"].contains(&line.mode.as_str())
        && size(line.stream)
        && line.game.is_none_or(size))
    .then(|| json!({"mode": line.mode, "game": line.game, "stream": line.stream}))
}
/// The codes the receiver may print about HDR; the app owns their wording.
const PICTURE_CODES: [&str; 4] = ["hdr", "hdr-game-sdr", "hdr-screen-off", "hdr-unavailable"];
/// One line of the receiver's output that the app shows: only known values are kept.
pub(super) fn note_receiver_line(report: &mut ReceiverReport, line: &str) {
    if let Some(notice) = line.strip_prefix("MyGS Steam service notice: ")
        && mygs_store_steam::session_monitor::valid_notice(notice)
    {
        report.service_notice = Some(notice.to_owned());
    }
    if let Some(code) = line.strip_prefix("MyGS picture: ")
        && PICTURE_CODES.contains(&code)
    {
        report.picture = Some(code.to_owned());
    }
    if let Some(codec) = line.strip_prefix("MyGS codec: ")
        && ["h264", "hevc", "av1"].contains(&codec)
    {
        report.codec = Some(codec.to_owned());
    }
    if let Some(role) = line
        .strip_prefix("MyGS role: ")
        .filter(|role| ["lead", "joined"].contains(role))
    {
        report.role = Some(role.to_owned());
    }
    if let Some(text) = line.strip_prefix("MyGS stream summary: ") {
        report.summary = Some(text.chars().take(512).collect());
    }
    if let Some(stage) = line
        .strip_prefix("MyGS connect failed: ")
        .and_then(mss_transport::ConnectStage::from_id)
    {
        report.failed_stage = Some(stage);
    }
    if let Some(text) = line.strip_prefix("MyGS resolution: ") {
        report.resolution = resolution_line(text);
    }
    if let Some(reason) = line
        .strip_prefix("MyGS end reason: ")
        .and_then(|id| serde_json::from_value(json!(id)).ok())
    {
        report.end_reason = Some(reason);
    }
}
impl ReceiverReport {
    /// A receiver just spawned. Until the host's first frame the phase names no launch step:
    /// the app would read `starting` as Starting game and could never show an earlier step.
    pub(super) fn connecting() -> Self {
        Self {
            phase: "connecting".into(),
            ..Default::default()
        }
    }
    /// A checked progress frame (`startup_progress`).
    pub(super) fn progress(&mut self, frame: Value) {
        self.phase = frame["phase"].as_str().unwrap_or_default().into();
        self.launch = frame;
    }
    /// `stage`, `stages` or `note` of the host's last frame, only while this launch starts:
    /// the frame stays after it, and is neither the next launch's nor a note on Playing.
    pub(super) fn step(&self, key: &str) -> &Value {
        if matches!(self.phase.as_str(), "preparing" | "starting") {
            &self.launch[key]
        } else {
            &Value::Null
        }
    }
    pub(super) fn record_exit(&mut self, code: Option<i32>, success: bool) {
        self.exit_code = code;
        self.phase = if success || code == Some(mss_transport::CONTINUED_EXIT_CODE) {
            "stopped"
        } else {
            "failed"
        }
        .into();
    }

    pub(super) fn continued_notice(&self) -> Option<&str> {
        if self.exit_code != Some(mss_transport::CONTINUED_EXIT_CODE) {
            return None;
        }
        self.stderr
            .lines()
            .rev()
            .find(|line| line.starts_with("Continued on "))
    }

    /// The words for a failure the receiver named by code: why it ended the stream, else the
    /// start stage it stopped at. A launch refusal keeps the host's own text. connection-ended
    /// names no reason: the stage, else the old words, as for no reason at all.
    pub(super) fn named_failure(&self) -> Option<String> {
        if let Some(reason) = self
            .end_reason
            .filter(|r| *r != mss_transport::CloseReason::ConnectionEnded)
        {
            return Some(reason.advice().into());
        }
        self.failed_stage
            .filter(|stage| *stage != mss_transport::ConnectStage::Launch)
            .map(mss_transport::ConnectStage::failure)
    }

    pub(super) fn typed_refusal(&self) -> Option<TypedError> {
        self.refusal.clone().or_else(|| {
            let reason = mss_transport::QualityRefusal::from_exit(self.exit_code)?;
            TypedError::from_reply(&json!({"error": reason.wire(), "message": reason.message()}))
        })
    }
}
/// `receiver_active` as of the last start, stop or status read: the pad thread reads it every
/// tick without taking `lock()`.
static RECEIVER_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn receiver_running() -> bool {
    RECEIVER_RUNNING.load(std::sync::atomic::Ordering::Relaxed)
}
fn note_receiver_running(running: bool) {
    if RECEIVER_RUNNING.swap(running, std::sync::atomic::Ordering::SeqCst) != running {
        crate::navigation::wake();
    }
}
pub(super) fn receiver_snapshot() -> Result<Value> {
    let mut state = lock()?;
    let exit = match state.receiver.as_mut() {
        Some(child) => child.try_wait()?,
        None => None,
    };
    let running = state.receiver.is_some() && exit.is_none();
    let mut report = state
        .receiver_report
        .lock()
        .map_err(|_| anyhow::anyhow!("receiver report unavailable"))?;
    if let Some(exit) = exit {
        report.record_exit(exit.code(), exit.success());
        if report.exit_code == Some(mss_transport::REVOKED_EXIT_CODE) && report.error.is_none() {
            report.error = Some(revoked_launch(
                report.exit_code,
                report.stderr.trim().to_owned(),
            ));
        }
    }
    let refusal = report.typed_refusal();
    let error = refusal
        .as_ref()
        .map(|reason| reason.message.clone())
        .or_else(|| {
            (report.phase == "failed")
                .then(|| report.named_failure())
                .flatten()
        })
        .or_else(|| report.error.clone())
        .or_else(|| {
            (report.phase == "failed").then(|| {
                if report.stderr.trim().is_empty() {
                    "Receiver exited before playback completed".into()
                } else {
                    report.stderr.trim().to_owned()
                }
            })
        });
    // Older store refusals can still arrive as text.
    let typed = refusal.or_else(|| error.as_deref().and_then(text_error));
    note_receiver_running(running || report.phase == "stopping");
    Ok(
        json!({"running":running||report.phase=="stopping","phase":if report.phase.is_empty(){"idle"}else{&report.phase},"stage":report.step("stage"),"stages":report.step("stages"),"note":report.step("note"),"progress":report.step("progress"),"error":error,"errorCode":typed.as_ref().map(|t|&t.code),"errorCategory":typed.as_ref().map(|t|&t.category),"errorChoice":typed.as_ref().and_then(|t|t.choice.as_ref()),"errorTakeOver":typed.as_ref().and_then(|t|t.take_over.as_ref()),"continuedNotice":report.continued_notice(),"endReason":report.end_reason,"exitCode":report.exit_code,"serviceNotice":report.service_notice,"picture":report.picture,"codec":report.codec,"role":report.role,"resolution":report.resolution,"summary":report.summary,"statsOverlay":state.store.settings["receiver"]["statsOverlay"],"statsOverlayEvent":state.stats_overlay_events}),
    )
}
pub fn receiver_active() -> bool {
    receiver_snapshot()
        .map(|v| v["running"] == true)
        .unwrap_or(false)
}
pub(super) async fn read_startup<R: tokio::io::AsyncRead + Unpin>(reader: &mut R) -> Result<Value> {
    let mut bytes = Vec::new();
    loop {
        let mut byte = [0];
        ensure!(
            reader.read(&mut byte).await? != 0,
            "receiver exited before launch acknowledgement"
        );
        ensure!(bytes.len() < 65536, "receiver startup reply exceeds 64KiB");
        bytes.push(byte[0]);
        if byte[0] == b'\n' {
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(value) => {
                    if startup_progress(&value)?.is_some() {
                        return Ok(value);
                    }
                    ensure!(value["ok"].is_boolean(), "invalid native startup reply");
                    if value["ok"] == false
                        && let Some(typed) = TypedError::from_reply(&value)
                    {
                        return Err(typed.into());
                    }
                    ensure!(
                        value["ok"] == true,
                        "{}",
                        value["message"].as_str().unwrap_or("host rejected launch")
                    );
                    return Ok(value);
                }
                Err(error) if error.is_eof() => {}
                Err(_) => bail!("invalid native startup reply"),
            }
        }
    }
}
/// The launch stages a host may name (`mygs_library::log::LAUNCH_STAGES`).
const LAUNCH_STAGES: [&str; 8] = [
    "checking",
    "starting_steam",
    "signing_in",
    "setting_up_steam",
    "installing_requirements",
    "syncing_saves",
    "starting_game",
    "playing",
];
/// Only the owned receiver's versioned progress frames are accepted here: v1 with its two
/// keys, or v2/v3 with its five (stage names and the note are checked), and a preparing frame
/// with a store update's `progress` (0 to 1) as a sixth (launch-update-progress-v1).
pub(super) fn startup_progress(value: &Value) -> Result<Option<&str>> {
    if value.get("mygs_launch_progress").is_none() {
        return Ok(None);
    }
    let keys = value.as_object().map_or(0, |o| o.len());
    let stage = |v: &Value| v.as_str().is_some_and(|s| LAUNCH_STAGES.contains(&s));
    let ready_wait = value["mygs_launch_progress"] == mss_transport::GAME_READY_PROGRESS_VERSION
        && value["phase"] == "starting"
        && value["stage"] == "starting_game";
    let progress = value.get("progress").and_then(Value::as_f64);
    let with_progress = value["phase"] == "preparing"
        && progress.is_some_and(|progress| (0.0..=1.0).contains(&progress));
    let staged = (value["mygs_launch_progress"] == 2 || ready_wait)
        && (keys == 5 || (keys == 6 && with_progress))
        && stage(&value["stage"])
        && value["stages"]
            .as_array()
            .is_some_and(|all| all.iter().all(stage))
        && (value.get("note").is_some_and(Value::is_null)
            || matches!(value["note"].as_str(), Some("slow" | "repeat")));
    ensure!(
        staged || (value["mygs_launch_progress"] == 1 && keys == 2),
        "Invalid launch preparation progress"
    );
    let phase = value["phase"]
        .as_str()
        .context("Invalid launch preparation phase")?;
    ensure!(
        matches!(phase, "preparing" | "starting"),
        "Invalid launch preparation phase"
    );
    Ok(Some(phase))
}
/// Follows the receiver's progress frames to its final reply. Startup has one 35 s limit
/// from its first frame, extended once for a negotiated compositor readiness wait.
pub(super) async fn follow_startup<R: tokio::io::AsyncRead + Unpin>(
    output: &mut R,
    report: &Mutex<ReceiverReport>,
    initial: &str,
    started: tokio::time::Instant,
) -> Result<Value> {
    // The host's 180 s preparation, and once a frame carries a store update's progress the 15
    // minutes it may hold the launch (CLIENT_UPDATE_LIMIT in host/src/launch_progress).
    let mut preparation_deadline = started + Duration::from_secs(180);
    const START_BUDGET: Duration = Duration::from_secs(35);
    let mut launch_deadline =
        (initial == "starting").then(|| tokio::time::Instant::now() + START_BUDGET);
    let mut ready_wait = false;
    loop {
        let now = tokio::time::Instant::now();
        let deadline = launch_deadline
            .unwrap_or_else(|| preparation_deadline.min(now + Duration::from_secs(20)));
        let value = tokio::time::timeout_at(deadline, read_startup(output))
            .await
            .context("Game preparation did not finish or stopped reporting progress")??;
        match startup_progress(&value)? {
            Some("preparing") => {
                ensure!(
                    launch_deadline.is_none(),
                    "Game preparation restarted after launch began"
                );
                if value.get("progress").is_some() {
                    preparation_deadline = started + Duration::from_secs(180 + 15 * 60);
                }
            }
            Some("starting") => {
                let deadline = launch_deadline
                    .get_or_insert_with(|| tokio::time::Instant::now() + START_BUDGET);
                if value["mygs_launch_progress"] == mss_transport::GAME_READY_PROGRESS_VERSION
                    && !ready_wait
                {
                    ready_wait = true;
                    *deadline += mss_transport::GAME_READY_TIMEOUT - mss_transport::CONTROL_TIMEOUT;
                }
            }
            Some(_) => unreachable!(),
            None => return Ok(value),
        }
        if let Ok(mut status) = report.lock() {
            status.progress(value);
        }
    }
}
pub(super) async fn watch_receiver_startup<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    mut output: R,
    report: Arc<Mutex<ReceiverReport>>,
    pid: Option<u32>,
    initial: String,
    started: tokio::time::Instant,
) {
    let result = follow_startup(&mut output, &report, &initial, started).await;
    // Cancellation or a later launch may already own State. Never reap another child.
    let _operations = OPERATIONS.get_or_init(Default::default).lock().await;
    if !lock().is_ok_and(|state| {
        state
            .receiver
            .as_ref()
            .is_some_and(|child| child.id() == pid)
    }) {
        return;
    }
    match result {
        Ok(_) => {
            if let Ok(mut status) = report.lock() {
                status.phase = "accepted".into();
            }
            tokio::spawn(watch_receiver_output(output, report));
        }
        Err(error) => {
            let cleanup = stop_child(true).await;
            if let Ok(mut status) = report.lock() {
                status.phase = "failed".into();
                status.refusal = error.downcast_ref::<TypedError>().cloned();
                status.error = Some(if cleanup.is_ok() {
                    error.to_string()
                } else {
                    "Game preparation stopped; receiver cleanup needs attention".into()
                });
            }
        }
    }
}
fn stats_overlay_event(line: &[u8]) -> Option<bool> {
    let value: Value = serde_json::from_slice(line).ok()?;
    if value["mygs_stats_overlay"] != 1 || value.as_object()?.len() != 2 {
        return None;
    }
    value["enabled"].as_bool()
}

async fn watch_receiver_output<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    report: Arc<Mutex<ReceiverReport>>,
) {
    let (mut line, mut read) = (Vec::with_capacity(128), [0u8; 1024]);
    let mut truncated = false;
    while let Ok(n) = reader.read(&mut read).await {
        if n == 0 {
            break;
        }
        for &byte in &read[..n] {
            if byte == b'\n' {
                if !truncated
                    && let Some(enabled) = stats_overlay_event(&line)
                    && let Ok(mut state) = lock()
                    && Arc::ptr_eq(&state.receiver_report, &report)
                {
                    let mut next = state.store.clone();
                    next.settings["receiver"]["statsOverlay"] = json!(enabled);
                    match save(&next) {
                        Ok(()) => {
                            state.store = next;
                            state.stats_overlay_events += 1;
                        }
                        Err(error) => mygs_library::log::line(
                            "client",
                            &format!("Save stream stats overlay: {error:#}"),
                        ),
                    }
                }
                line.clear();
                truncated = false;
            } else if line.len() < 128 {
                line.push(byte);
            } else {
                truncated = true;
            }
        }
    }
    // Stdout closes as the receiver exits: reap it, so the app gets the controllers back.
    while lock().is_ok_and(|state| Arc::ptr_eq(&state.receiver_report, &report))
        && receiver_snapshot().is_ok_and(|status| status["running"] == true)
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub(super) async fn capture_stderr<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    report: Arc<Mutex<ReceiverReport>>,
) {
    let mut bytes = [0; 2048];
    let mut tail = Vec::new();
    // The app's log keeps the client's lines too, bounded by `LogLimit`.
    let (mut partial, mut limit) = (Vec::new(), LogLimit::default());
    loop {
        match reader.read(&mut bytes).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                partial.extend_from_slice(&bytes[..n]);
                while let Some(end) = partial
                    .iter()
                    .position(|b| *b == b'\n')
                    .or_else(|| (partial.len() > 8192).then_some(8192))
                {
                    let line: Vec<u8> = partial.drain(..=end.min(partial.len() - 1)).collect();
                    let (suppressed, keep) = limit.admit(std::time::Instant::now());
                    if let Some(count) = suppressed {
                        mygs_library::log::line("client", &format!("{count} lines suppressed"));
                    }
                    if keep {
                        let text = String::from_utf8_lossy(&line);
                        mygs_library::log::line("client", text.trim_end());
                    }
                }
                tail.extend_from_slice(&bytes[..n]);
                if tail.len() > 8192 {
                    tail.drain(..tail.len() - 8192);
                }
                if let Ok(mut report) = report.lock() {
                    let text = String::from_utf8_lossy(&tail);
                    for line in text.lines() {
                        note_receiver_line(&mut report, line);
                    }
                    report.stderr = text.into_owned();
                }
            }
        }
    }
    if let Some(count) = limit.finish() {
        mygs_library::log::line("client", &format!("{count} lines suppressed"));
    }
}
/// The client's lines in the app's log: at most `PER_SECOND` a second, then one count of
/// the lines left out when the next second starts.
#[derive(Default)]
pub(super) struct LogLimit {
    second: Option<std::time::Instant>,
    kept: u32,
    suppressed: u32,
}
impl LogLimit {
    const PER_SECOND: u32 = 50;
    /// For a line at `now`: a count of suppressed lines to write first, and whether to
    /// write this line.
    pub(super) fn admit(&mut self, now: std::time::Instant) -> (Option<u32>, bool) {
        let mut report = None;
        let started = *self.second.get_or_insert(now);
        if now.duration_since(started) >= Duration::from_secs(1) {
            (self.second, self.kept) = (Some(now), 0);
            report = self.finish();
        }
        if self.kept < Self::PER_SECOND {
            self.kept += 1;
            (report, true)
        } else {
            self.suppressed += 1;
            (report, false)
        }
    }
    /// The count not yet reported, at the end of the stream.
    pub(super) fn finish(&mut self) -> Option<u32> {
        Some(std::mem::take(&mut self.suppressed)).filter(|n| *n > 0)
    }
}
#[cfg(test)]
mod log_limit_tests {
    use super::*;
    #[test]
    fn client_log_keeps_fifty_lines_a_second_then_counts_the_rest() {
        let start = std::time::Instant::now();
        let mut limit = LogLimit::default();
        for _ in 0..50 {
            assert_eq!(limit.admit(start), (None, true));
        }
        for _ in 0..7 {
            assert_eq!(
                limit.admit(start + Duration::from_millis(900)),
                (None, false)
            );
        }
        let next = start + Duration::from_millis(1000);
        assert_eq!(limit.admit(next), (Some(7), true));
        assert_eq!(limit.admit(next), (None, true), "reported once");
        for _ in 0..60 {
            limit.admit(next);
        }
        assert_eq!(limit.finish(), Some(12));
        assert_eq!(limit.finish(), None);
        // A quiet stretch: the next line opens a new second.
        assert_eq!(limit.admit(next + Duration::from_secs(5)), (None, true));
    }
}
/// `myclient` exits with `REVOKED_EXIT_CODE` when the host removed this device. The
/// message then starts with `device-revoked:` so the app marks the host "Pair again".
pub(super) fn revoked_launch(exit_code: Option<i32>, message: String) -> String {
    if exit_code == Some(mss_transport::REVOKED_EXIT_CODE)
        && !message.starts_with("device-revoked:")
    {
        format!("device-revoked:{message}")
    } else {
        message
    }
}
pub(super) fn take_over_source(payload: &Value) -> Result<Option<&Value>> {
    let Some(from) = payload.get("takeOverFrom") else {
        return Ok(None);
    };
    ensure!(
        from.as_object().is_some_and(|fields| fields.len() == 2)
            && ["game", "device"].into_iter().all(|key| {
                from[key]
                    .as_str()
                    .is_some_and(|id| !id.is_empty() && id.len() <= 128)
            }),
        "Invalid take-over source"
    );
    Ok(Some(from))
}

pub(super) fn take_over_args(from: Option<&Value>) -> Vec<String> {
    let mut args = vec!["--take-over".into()];
    if let Some(from) = from {
        args.extend(["--take-over-from".into(), from.to_string()]);
    }
    args
}

/// Continue the running game with a credential scoped to this worker and loopback.
pub(super) async fn continue_here(
    game: &str,
    options: Value,
    take_over_from: Option<&Value>,
) -> Result<Value> {
    let grant = control(json!({}), "session.continue-here").await?;
    if grant["window"] == true {
        // A game played on this host's own screen went back to its window: no receiver.
        return Ok(json!({"ok":true,"phase":"accepted","running":game,"local":true}));
    }
    play_here(game, options, &grant, take_over_from).await
}

/// This host's own fullscreen player on the stream `grant` (`session.continue-here`, or a
/// Play here the host answered with `continue_here`) gives.
pub(super) async fn play_here(
    game: &str,
    mut options: Value,
    grant: &Value,
    take_over_from: Option<&Value>,
) -> Result<Value> {
    options["windowed"] = json!(false);
    let args = receiver_play_args(game, false, &options)?;
    let mut command = Command::new(executable(mygs_library::programs::CLIENT)?);
    let port =
        serde_json::from_value::<u16>(grant["port"].clone()).context("invalid receiver port")?;
    ensure!(port != 0, "invalid receiver port");
    let certificate = grant["certificate_der"]
        .as_str()
        .and_then(|hex| mss_transport::cursor::unhex(hex).ok())
        .filter(|der| !der.is_empty())
        .context("invalid receiver certificate")?;
    let stream_grant = json!({"device":text(grant, "device")?,"token":text(grant, "token")?});
    let bootstrap = super::group::receiver_bootstrap(&certificate, Some(stream_grant)).await?;
    command
        .arg(format!("127.0.0.1:{port}"))
        .args(args)
        .args(take_over_args(take_over_from));
    start_receiver(command, &bootstrap).await
}

/// Start `myclient` with `keys` on its stdin (never argv).
pub(super) async fn start_receiver(mut command: Command, keys: &[u8]) -> Result<Value> {
    // The player presents on the display's GPU; the webview's PRIME choice is not its own.
    for (name, _) in crate::webview_gpu::not_for_children() {
        command.env_remove(name);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped receiver stdin");
    let sent = tokio::time::timeout(Duration::from_secs(5), stdin.write_all(keys))
        .await
        .context("receiver bootstrap timed out")
        .and_then(|result| result.context("receiver bootstrap failed"));
    drop(stdin);
    if let Err(error) = sent {
        let _ = child.kill().await;
        return Err(error);
    }
    let pid = child.id();
    let mut output = child.stdout.take().context("receiver stdout missing")?;
    let stderr = child.stderr.take().context("receiver stderr missing")?;
    let report = Arc::new(Mutex::new(ReceiverReport::connecting()));
    {
        let mut state = lock()?;
        state.receiver = Some(child);
        state.receiver_report = report.clone();
        note_receiver_running(true);
    }
    tokio::spawn(capture_stderr(stderr, report.clone()));
    let accepted = tokio::time::timeout(Duration::from_secs(35), read_startup(&mut output))
        .await
        .context("receiver launch acknowledgement timed out")
        .and_then(|result| result);
    match accepted {
        Ok(reply) => {
            if let Some(phase) = startup_progress(&reply)? {
                let phase = phase.to_owned();
                if let Ok(mut status) = report.lock() {
                    status.progress(reply);
                }
                tokio::spawn(watch_receiver_startup(
                    output,
                    report,
                    pid,
                    phase.clone(),
                    tokio::time::Instant::now(),
                ));
                return Ok(json!({"ok":true,"pid":pid,"phase":phase,"running":false}));
            }
            if let Ok(mut report) = report.lock() {
                report.phase = "accepted".into();
            }
            tokio::spawn(watch_receiver_output(output, report));
            Ok(
                json!({"ok":true,"pid":pid,"phase":"accepted","running":reply["running"],"session_id":reply["session_id"]}),
            )
        }
        Err(error) => {
            // Reap this exact child; a rejected launch is not a running receiver.
            let cleanup = stop_child(true).await;
            let message = if let Ok(mut report) = report.lock() {
                let message = if error.to_string()
                    == "receiver exited before launch acknowledgement"
                    && !report.stderr.trim().is_empty()
                {
                    report.stderr.trim().to_owned()
                } else {
                    error.to_string()
                };
                // A host that removed this device: the app marks it Pair again.
                let message = revoked_launch(report.exit_code, message);
                report.phase = "failed".into();
                report.refusal = error.downcast_ref::<TypedError>().cloned();
                report.error = Some(message.clone());
                message
            } else {
                error.to_string()
            };
            cleanup.context(format!("{message}; receiver shutdown failed"))?;
            if error.is::<TypedError>() {
                return Err(error);
            }
            bail!("{message}")
        }
    }
}
/// Allows the host's shutdown deadline and time for the process to exit.
pub const BACKEND_STOP: Duration = Duration::from_secs(115);
// Management reads can warm the backend without the dispatch mutation gate.
// Keep Child ownership stable across every host start/stop entry point.
pub(super) static BACKEND_LIFECYCLE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub(super) async fn stop_child(receiver: bool) -> Result<()> {
    let _backend_lifecycle = if receiver {
        None
    } else {
        Some(BACKEND_LIFECYCLE.lock().await)
    };
    let child = {
        let mut s = lock()?;
        if receiver {
            s.receiver.take()
        } else {
            s.backend.take()
        }
    };
    if let Some(mut child) = child {
        if receiver && let Ok(mut report) = lock()?.receiver_report.lock() {
            report.phase = "stopping".into();
        }
        let result: Result<std::process::ExitStatus> = async {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            if !receiver {
                // The host stops its sessions, hosting and adapters, then exits.
                // `shutdown` has its own deadline; a failed request
                // falls through to SIGTERM, which the host handles the same way.
                if owned_control(
                    "shutdown",
                    child.id().context("missing child PID")?,
                    Duration::from_secs(30),
                )
                .await
                .is_ok()
                    && let Ok(status) = tokio::time::timeout(BACKEND_STOP, child.wait()).await
                {
                    return status.map_err(Into::into);
                }
            }
            let pid = child.id().context("missing child PID")?;
            let signalled = unsafe {
                libc::kill(
                    pid as i32,
                    if receiver {
                        libc::SIGINT
                    } else {
                        libc::SIGTERM
                    },
                )
            };
            ensure!(signalled == 0, "could not signal owned child");
            tokio::time::timeout(Duration::from_secs(20), child.wait())
                .await
                .context("owned process has not acknowledged shutdown; retry")?
                .map_err(Into::into)
        }
        .await;
        match result {
            Ok(status) => {
                if receiver && let Ok(mut report) = lock()?.receiver_report.lock() {
                    report.phase = "stopped".into();
                    report.exit_code = status.code();
                }
                if receiver {
                    note_receiver_running(false);
                }
            }
            Err(error) => {
                let mut s = lock()?;
                if receiver {
                    s.receiver = Some(child)
                } else {
                    s.backend = Some(child)
                };
                return Err(error);
            }
        }
    }
    Ok(())
}
pub(super) fn executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
/// The `myhost` this app starts: an explicit `MYGS_HOST_BINARY`, else the one next to the
/// app, else a package's `libexec/` beside the app, else the copy under `~/.local/opt/mygs/libexec`.
pub(crate) fn host_binary(
    app_dir: &Path,
    home: &Path,
    explicit: Option<PathBuf>,
) -> Result<PathBuf> {
    if let Some(path) = explicit {
        ensure!(
            path.is_absolute() && executable_file(&path),
            "MYGS_HOST_BINARY must name an existing, executable, absolute binary path"
        );
        return Ok(path);
    }
    let host = mygs_library::programs::HOST;
    [
        app_dir.join(host),
        app_dir.join("libexec").join(host),
        home.join(".local/opt/mygs/libexec").join(host),
    ]
    .into_iter()
    .find(|p| executable_file(p))
    .context("installed myhost was not found")
}
/// The host's GPU and cache environment, shared by detached launches and the user unit.
pub(crate) fn host_spawn_env(home: &Path) -> Vec<(&'static str, std::ffi::OsString)> {
    let cache = mygs_library::layout::host_cache(home);
    vec![
        ("__NV_PRIME_RENDER_OFFLOAD", "1".into()),
        ("__VK_LAYER_NV_optimus", "NVIDIA_only".into()),
        ("XDG_CACHE_HOME", cache.clone().into()),
        (
            "__GL_SHADER_DISK_CACHE_PATH",
            cache.join("nvidia/GLCache").into(),
        ),
        ("CUDA_CACHE_PATH", cache.join("ComputeCache").into()),
        ("MESA_SHADER_CACHE_DIR", cache.into()),
    ]
}
/// Variables the wrapper unset: they would change how the host starts.
pub(crate) const HOST_UNSET_ENV: [&str; 2] = ["MYGS_HOST_SYSTEMCTL", "MYGS_HOST_NO_AUTOSTART"];
/// Connect to the running host or start it (the app never owns it).
pub(super) async fn start_backend() -> Result<Value> {
    let _backend_lifecycle = BACKEND_LIFECYCLE.lock().await;
    let owner = crate::host_service::ensure_running().await?;
    if control(json!({}), "status").await?["stop_after_game"] == true {
        // The uid-checked control socket is enough to cancel a stop the user can
        // otherwise not undo.
        control(json!({}), "cancel-stop-after-game").await?;
    }
    // Start hosting means hosting on, also after Hosting off.
    control(json!({}), "hosting.enable").await?;
    Ok(json!({
        "ok": true,
        "owned": owner != crate::host_service::HostOwner::External,
        "stop_after_game": false,
        "hosting": true
    }))
}
pub fn initialize_log() {
    if !std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        let _ = crate::log_file::sink(&host_log_path(&home()), false);
    }
}

/// The host's output while this app owns it.
pub(crate) fn host_log_path(home: &Path) -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"));
    data.join(mygs_library::layout::DESKTOP_DATA)
        .join("host.log")
}

#[cfg(test)]
mod stats_overlay_tests {
    use super::stats_overlay_event;

    #[test]
    fn receiver_overlay_toggle_is_a_versioned_boolean() {
        assert_eq!(
            stats_overlay_event(br#"{"mygs_stats_overlay":1,"enabled":true}"#),
            Some(true)
        );
        assert_eq!(
            stats_overlay_event(br#"{"mygs_stats_overlay":1,"enabled":false}"#),
            Some(false)
        );
        assert_eq!(
            stats_overlay_event(br#"{"mygs_stats_overlay":1,"enabled":"true"}"#),
            None
        );
        assert_eq!(
            stats_overlay_event(br#"{"mygs_stats_overlay":2,"enabled":true}"#),
            None
        );
    }
}
