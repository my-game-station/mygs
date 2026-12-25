mod client_io;
use anyhow::{Context, Result, bail, ensure};
use client_io::media_datagrams::MediaDatagrams;
use client_io::{DecodedBuffer, SessionMedia, TouchReader};
use controller_relay::bt_audio::{
    AudioStats, ControllerAudioOutput, controller_audio_bus, open_speaker,
};
use input_latency::{InputLatency, PadRead, PadReads, forwarded_pad_reads};
use mss_transport::*;
use mygs_host::*;
use myinput::{Feedback, InputEnvelope, InputState, PhysicalInput, PhysicalRumble};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, sync::mpsc, task::JoinHandle};

/// Receiver limits are caps, not host bitrate or codec capability assertions.
#[derive(Default)]
struct ReceiverQuality {
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<u32>,
    /// A fractional display rate x1000 (59940); sets `fps` to the rate it rounds up to.
    fps_millis: Option<u32>,
    bitrate_kbps: Option<u32>,
    /// `streaming.max_bitrate`: the most Mbps Automatic bitrate may send this device.
    max_bitrate_mbps: Option<u32>,
    audio_codec: Option<mss_audio::AudioCodec>,
    fec: Option<bool>,
    fec_adaptive: Option<bool>,
    fec_rs: Option<bool>,
    audio_fec: Option<bool>,
    stats_overlay: Option<bool>,
    video_transport: Option<String>,
    loss_recovery: Option<String>,
    /// `streaming.chroma`: `444` asks for 4:4:4 where this device's decoder plays it.
    chroma: Option<String>,
    /// `streaming.packet_size`: standard, auto or a smaller explicit size.
    packet_size: Option<String>,
    /// `streaming.media_encryption`: auto, on or off.
    media_encryption: Option<String>,
    late_window_ms: Option<u32>,
    early_loss: Option<bool>,
    frame_cap: Option<String>,
    pacing: Option<bool>,
    wifi_guard: Option<String>,
    decoder: Option<String>,
    zero_copy: Option<String>,
    /// `streaming.vsync` and `streaming.vrr`: how this device's window waits for its screen.
    vsync: Option<String>,
    adaptive_sync: Option<bool>,
    host_output: Option<HostOutput>,
    /// `streaming.audio_channels`: stereo, 5.1 or 7.1.
    audio_channels: Option<String>,
    /// `streaming.audio`: off asks the host for no audio.
    audio: Option<bool>,
    /// `streaming.audio_frame`: Opus frames of 5 or 10 ms.
    audio_frame: Option<String>,
    aspect: Option<AspectMode>,
    /// `input.swap_face_buttons`: A/B and X/Y swapped on every pad this device sends.
    swap_face_buttons: Option<bool>,
    /// `streaming.swap_mouse_buttons` and `streaming.reverse_scroll`.
    swap_mouse_buttons: Option<bool>,
    reverse_scroll: Option<bool>,
    /// Off turns every controller shortcut off; `pad_leave` and `pad_stats` are each
    /// shortcut's chord (`streaming.pad_leave`, `streaming.pad_stats`).
    pad_combos: Option<bool>,
    pad_leave: Option<String>,
    pad_stats: Option<String>,
    /// Controllers keep playing without focus unless this is off (no setting; test tools).
    background_pads: Option<bool>,
    mute_unfocused: Option<bool>,
    /// `streaming.microphone`: send this device's microphone to a host that takes it.
    microphone: Option<bool>,
    /// The game's Resolution is Follow the game here: the launch asks the host to follow.
    follow_game: Option<bool>,
}
impl ReceiverQuality {
    fn parse(options: &[String]) -> Result<Self> {
        let mut result = Self::default();
        for (index, option) in options.iter().enumerate() {
            let (target, range) = match option.as_str() {
                "--width" => (&mut result.width, 64..=8192),
                "--height" => (&mut result.height, 64..=8192),
                "--fps" => (&mut result.fps, 30..=240),
                "--fps-millis" => (&mut result.fps_millis, 30_000..=240_000),
                "--late-window" => (&mut result.late_window_ms, 20..=200),
                _ => continue,
            };
            ensure!(target.is_none(), "duplicate {option}");
            let value: u32 = options
                .get(index + 1)
                .with_context(|| format!("{option} requires an integer"))?
                .parse()
                .with_context(|| format!("{option} requires an unsigned integer"))?;
            ensure!(range.contains(&value), "{option} must be in {range:?}");
            *target = Some(value);
        }
        if let Some(millis) = result.fps_millis {
            let fps = millis.div_ceil(1000);
            ensure!(
                result.fps.is_none_or(|value| value == fps),
                "--fps-millis must round up to --fps"
            );
            result.fps = Some(fps);
        }
        for (index, option) in options.iter().enumerate() {
            if option == "--aspect" {
                ensure!(result.aspect.is_none(), "duplicate --aspect");
                result.aspect = Some(AspectMode::parse(
                    options
                        .get(index + 1)
                        .context("--aspect requires a value")?,
                )?);
            }
        }
        let mut show_local = None;
        let mut local_audio = None;
        for (index, option) in options.iter().enumerate() {
            let target = match option.as_str() {
                "--show-host" => &mut show_local,
                "--host-audio" => &mut local_audio,
                "--pacing" => &mut result.pacing,
                "--adaptive-sync" => &mut result.adaptive_sync,
                "--early-loss" => &mut result.early_loss,
                "--audio-fec" => &mut result.audio_fec,
                "--audio" => &mut result.audio,
                "--stats-overlay" => &mut result.stats_overlay,
                "--swap-face-buttons" => &mut result.swap_face_buttons,
                "--swap-mouse-buttons" => &mut result.swap_mouse_buttons,
                "--reverse-scroll" => &mut result.reverse_scroll,
                "--pad-combos" => &mut result.pad_combos,
                "--background-pads" => &mut result.background_pads,
                "--mute-unfocused" => &mut result.mute_unfocused,
                "--microphone" => &mut result.microphone,
                "--follow-game" => &mut result.follow_game,
                _ => continue,
            };
            ensure!(target.is_none(), "duplicate {option}");
            *target = Some(match options.get(index + 1).map(String::as_str) {
                Some("on") => true,
                Some("off") => false,
                _ => bail!("{option} must be on or off"),
            });
        }
        if show_local.is_some() || local_audio.is_some() {
            result.host_output = Some(HostOutput {
                show_local: show_local.unwrap_or(false),
                local_audio: local_audio.unwrap_or(false),
                audio_channels: None,
            });
        }
        for (flag, target, allowed) in [
            (
                "--video-transport",
                &mut result.video_transport,
                &["udp", "quic"][..],
            ),
            (
                "--loss-recovery",
                &mut result.loss_recovery,
                &["request", "wait", "invalidate", "intra_refresh"][..],
            ),
            ("--frame-cap", &mut result.frame_cap, &["single", "off"][..]),
            ("--chroma", &mut result.chroma, &["420", "444"][..]),
            (
                "--packet-size",
                &mut result.packet_size,
                &["standard", "auto", "1100", "1000"][..],
            ),
            (
                "--media-encryption",
                &mut result.media_encryption,
                &["auto", "on", "off"][..],
            ),
            ("--audio-frame", &mut result.audio_frame, &["5", "10"][..]),
            ("--wifi-guard", &mut result.wifi_guard, &["auto", "off"][..]),
            (
                "--decoder",
                &mut result.decoder,
                &["auto", "software", "hardware"][..],
            ),
            ("--zero-copy", &mut result.zero_copy, &["off", "auto"][..]),
            (
                "--pad-leave",
                &mut result.pad_leave,
                &["start+select+lb+rb", "start+select+l3+r3", "off"][..],
            ),
            (
                "--pad-stats",
                &mut result.pad_stats,
                &["select+lb+rb+x", "select+lb+rb+y", "off"][..],
            ),
            ("--vsync", &mut result.vsync, &["auto", "on", "off"][..]),
            (
                "--audio-channels",
                &mut result.audio_channels,
                &["stereo", "5.1", "7.1"][..],
            ),
        ] {
            for (index, _) in options.iter().enumerate().filter(|(_, arg)| *arg == flag) {
                ensure!(target.is_none(), "duplicate {flag}");
                let value = options
                    .get(index + 1)
                    .with_context(|| format!("{flag} requires a value"))?;
                ensure!(
                    allowed.contains(&value.as_str()),
                    "{flag} must be {}",
                    allowed.join(" or ")
                );
                *target = Some(value.clone());
            }
        }
        let option = |name: &str, env: &str| {
            options
                .iter()
                .position(|x| x == name)
                .map(|i| {
                    options
                        .get(i + 1)
                        .cloned()
                        .map(Some)
                        .with_context(|| format!("{name} requires a value"))
                })
                .unwrap_or_else(|| Ok(std::env::var(env).ok().filter(|v| !v.is_empty())))
        };
        if let Some(v) = option("--bitrate", "MYGS_STREAM_BITRATE_KBPS")? {
            let kbps: u32 = v.parse().context("--bitrate requires kbps")?;
            ensure!(
                (1000..=360_000).contains(&kbps),
                "--bitrate must be 1000..=360000 kbps"
            );
            result.bitrate_kbps = Some(kbps);
        }
        if let Some(v) = option("--max-bitrate", "MYGS_STREAM_MAX_BITRATE_MBPS")? {
            let mbps: u32 = v.parse().context("--max-bitrate requires Mbps")?;
            ensure!(
                (1..=360).contains(&mbps),
                "--max-bitrate must be 1..=360 Mbps"
            );
            result.max_bitrate_mbps = Some(mbps);
        }
        result.audio_codec = match option("--audio-codec", "MYGS_STREAM_AUDIO_CODEC")?.as_deref() {
            None => None,
            Some("opus") => Some(mss_audio::AudioCodec::Opus),
            Some("pcm") => Some(mss_audio::AudioCodec::RawPcm),
            Some(_) => bail!("--audio-codec must be opus or pcm"),
        };
        let fec = option("--fec", "MYGS_STREAM_FEC")?;
        result.fec_adaptive = matches!(fec.as_deref(), None | Some("adaptive")).then_some(true);
        result.fec = match fec.as_deref() {
            None | Some("adaptive" | "on") => Some(true),
            Some("off") => Some(false),
            Some(_) => bail!("--fec must be adaptive, on or off"),
        };
        // Reed-Solomon video parity wherever the host offers it; xor is the switch back.
        result.fec_rs = match option("--fec-scheme", "MYGS_STREAM_FEC_SCHEME")?.as_deref() {
            None | Some("auto") => (result.fec == Some(true)).then_some(true),
            Some("xor") => None,
            Some(_) => bail!("--fec-scheme must be auto or xor"),
        };
        Ok(result)
    }
    /// The surround layout to ask for: the wanted one, cut down to what the output device
    /// plays, and only from a host that takes it. Anything else is stereo (`None`).
    fn surround(&self, server: &[String], device: impl FnOnce() -> Option<u8>) -> Option<u8> {
        let wanted = match self.audio_channels.as_deref() {
            Some("5.1") => 6,
            Some("7.1") => 8,
            _ => return None,
        };
        if !server
            .iter()
            .any(|v| v == mygs_host::AUDIO_LAYOUT_CAPABILITY)
        {
            return None;
        }
        match device()? {
            8.. => Some(wanted),
            6 | 7 => Some(6),
            _ => None,
        }
    }
    fn request_recovery(&self) -> bool {
        self.loss_recovery.as_deref() != Some("wait")
    }
    /// Invalidate and Intra refresh report lost frames only to a host listing it; any other
    /// host gets the keyframe requests of Request.
    fn ref_invalidation(&self, server: &[String]) -> bool {
        matches!(
            self.loss_recovery.as_deref(),
            Some("invalidate" | "intra_refresh")
        ) && server.iter().any(|c| c == REF_INVALIDATE_CAPABILITY)
    }
    fn intra_refresh(&self, server: &[String]) -> bool {
        self.loss_recovery.as_deref() == Some("intra_refresh") && self.ref_invalidation(server)
    }

    /// Rows 82 and 85: the `receiver_capabilities` entries for 4:4:4 on each listed codec
    /// whose decoder plays it (only with `--chroma 444`), and the slices a software decoder
    /// wants. Nothing for the defaults on a hardware decoder: today's stream.
    fn decode_entries(
        &self,
        codecs: &[mss_media::VideoCodec],
        decodes_444: impl Fn(mss_media::VideoCodec) -> bool,
        slices: Option<u32>,
    ) -> Vec<String> {
        let mut entries: Vec<String> = codecs
            .iter()
            .filter(|&&c| self.chroma.as_deref() == Some("444") && decodes_444(c))
            .map(|&c| mygs_host::receiver_caps::chroma_444_entry(c))
            .collect();
        entries.extend(slices.map(|n| format!("{}{n}", mss_transport::DECODE_SLICES_PREFIX)));
        entries
    }

    /// the `max-packet-<n>` entry for a host listing `packet-size-v1`. Auto asks for
    /// the large size, which the host uses only on a LAN route it confirmed; Standard asks
    /// nothing.
    fn packet_entry(&self, server: &[String]) -> Option<String> {
        let size = match self.packet_size.as_deref()? {
            "auto" => mss_transport::LARGE_PACKET.to_string(),
            "standard" => return None,
            explicit => explicit.to_owned(),
        };
        server
            .iter()
            .any(|c| c == mss_transport::PACKET_SIZE_CAPABILITY)
            .then(|| format!("{}{size}", mss_transport::MAX_PACKET_PREFIX))
    }

    /// The `max-mbps-<n>` entry: Automatic bitrate stays at or under it on a host that reads
    /// it. Any other host ignores the entry.
    fn max_bitrate_entry(&self) -> Option<String> {
        self.max_bitrate_mbps
            .map(|mbps| format!("{}{mbps}", mss_transport::MAX_BITRATE_PREFIX))
    }

    /// Continue here over loopback (`client_io::local_stream`): no video or audio parity, the
    /// shortest late window and zero-copy decode where it works; pacing goes off only when
    /// `unpaced` (the receive queue holds a keyframe burst). The latency profile is the
    /// caller's (Lowest latency). Returns the log line.
    fn local_stream(&mut self, unpaced: bool) -> String {
        self.fec = Some(false);
        self.fec_adaptive = None;
        self.fec_rs = None;
        self.audio_fec = Some(false);
        self.late_window_ms = Some(20);
        self.zero_copy = Some("auto".into());
        self.pacing = Some(!unpaced);
        format!(
            "MyGS local stream: fec=off audio_fec=off pacing={} late_window_ms=20 latency=low zero_copy=auto",
            if unpaced { "off" } else { "on reason=rmem_max" }
        )
    }

    fn apply(&self, capabilities: &mut ClientCapabilities) {
        capabilities.keyframe_requests &= self.request_recovery();
        capabilities.target_resolution =
            self.width.is_some() || self.height.is_some() || self.fps.is_some();
        capabilities.bitrate_kbps = self.bitrate_kbps;
        capabilities.adaptive_bitrate = self.bitrate_kbps.is_none();
        capabilities.audio_codec = self.audio_codec;
        capabilities.fec = self.fec;
        capabilities.fec_adaptive = self.fec_adaptive;
        capabilities.fec_rs = self.fec_rs;
        // streaming.audio_fec: Reed-Solomon audio parity, on unless switched off.
        capabilities.audio_fec = Some(self.audio_fec.unwrap_or(true));
        // Sent only when not today's default; dropped for a host that does not list them.
        capabilities.audio = self.audio.filter(|on| !on);
        capabilities.audio_frame_ms = (self.audio_frame.as_deref() == Some("10")).then_some(10);
        capabilities.media_sequence = Some(true);
        capabilities.video_transport = Some(match self.video_transport.as_deref() {
            Some("quic") => VideoTransport::Quic,
            _ => VideoTransport::Udp,
        });
        // The receiver gates every codec after loss, so the host may drop periodic keyframes.
        capabilities.recovery_codecs = self.request_recovery().then(|| {
            use mss_media::VideoCodec::*;
            vec![H264, Hevc, Av1]
        });
        capabilities.frame_cap = Some(match self.frame_cap.as_deref() {
            Some("off") => FrameCap::Off,
            _ => FrameCap::Single,
        });
        capabilities.pacing = Some(self.pacing.unwrap_or(true));
        if let Some(value) = self.width {
            capabilities.max_width = value;
        }
        if let Some(value) = self.height {
            capabilities.max_height = value;
        }
        if let Some(value) = self.fps {
            capabilities.max_fps = value;
        }
        capabilities.fps_millis = self.fps_millis;
    }
}

fn apply_launch_target(
    action: &mut Action,
    capabilities: &ClientCapabilities,
    aspect: Option<AspectMode>,
) -> Result<()> {
    if let Action::Launch { stream_target, .. } = action
        && (capabilities.target_resolution || aspect.is_some())
    {
        let target = StreamTarget {
            quality: None,
            aspect,
            fullscreen: None,
            hide_cursor: Some(true),
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
            width: capabilities.max_width / 2 * 2,
            height: capabilities.max_height / 2 * 2,
            fps: capabilities.max_fps,
        };
        target.validate()?;
        *stream_target = Some(target);
    }
    Ok(())
}

fn client_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    // block_on keeps the !Send SDL/display future on the calling thread. Quinn
    // endpoint/connection drivers must still drain UDP during synchronous SDL
    // texture uploads and presentation waits on that thread.
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
}
#[derive(Debug)]
struct ContinuedOn(String);

impl std::fmt::Display for ContinuedOn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Continued on {}", self.0)
    }
}

impl std::error::Error for ContinuedOn {}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let first = args.next();
    if first.as_deref() == Some("--codec-self-test") {
        return codec_self_test();
    }
    if first.as_deref() == Some("--list-usb") {
        print!(
            "{}",
            client_io::usb_forward::list(std::path::Path::new(mss_usbip_relay::USB_DEVICES))
        );
        return Ok(());
    }
    if first.as_deref() == Some("--display-mode") {
        // `--display-mode X Y` names the screen at a point, `--display-mode --monitor N` a screen.
        let first = args.next();
        let (origin, monitor) = if first.as_deref() == Some("--monitor") {
            let options = mss_window::WindowOptions::parse(&[
                "--monitor".into(),
                args.next().unwrap_or_default(),
            ])?;
            (None, options.monitor)
        } else {
            let origin = first
                .zip(args.next())
                .and_then(|(x, y)| Some([x.parse().ok()?, y.parse().ok()?]));
            (origin, None)
        };
        let (current, supported) =
            mss_window::desktop_modes(origin, monitor).context("no desktop display mode")?;
        let mode = mss_transport::display::closest_resolution(current, supported)
            .context("no supported desktop display mode")?;
        println!("{}", serde_json::to_string(&mode)?);
        return Ok(());
    }
    match client_runtime()?.block_on(run()) {
        Err(error) if mss_transport::is_revoked(&error) => {
            eprintln!("Access removed by the host. Pair again.");
            std::process::exit(mss_transport::REVOKED_EXIT_CODE);
        }
        Err(error) => {
            if let Some(notice) = error.downcast_ref::<ContinuedOn>() {
                eprintln!("{notice}");
                std::process::exit(mss_transport::CONTINUED_EXIT_CODE);
            }
            let Some(reason) = error.downcast_ref::<QualityRefusal>() else {
                client_io::connect_stages::report_failure();
                return Err(error);
            };
            println!(
                "{}",
                serde_json::json!({"ok":false,"message":reason.message(),"error":reason.wire()})
            );
            eprintln!("{reason}");
            std::process::exit(*reason as i32);
        }
        result => result,
    }
}
/// the recorded samples through every installed decoder, as a table to send back.
/// Fails when a sample played on no decoder.
fn codec_self_test() -> Result<()> {
    use mss_player::codec_self_test as test;
    println!(
        "MyGS codec self-test, myclient {}, {}",
        env!("CARGO_PKG_VERSION"),
        test::gstreamer_version()
    );
    let rows = test::run();
    print!("{}", test::table(&rows));
    let unplayable = test::unplayable(&rows);
    ensure!(
        unplayable.is_empty(),
        "no decoder played {}",
        unplayable.join(", ")
    );
    Ok(())
}
/// The commands of `myclient HOST:PORT <command>`.
const COMMANDS: [&str; 7] = [
    "list",
    "status",
    "launch",
    "resume",
    "close",
    "disconnect",
    "watch",
];
/// The command line after the program: `HOST:PORT <command> [GAME] [options]`. The keys come
/// over stdin only (`client_keys::Keys`), so a certificate or credential path is a usage error.
fn command_line(a: &[String]) -> Result<&str> {
    let command = a.get(2).map(String::as_str);
    match command {
        Some(command) if a.len() >= 3 && COMMANDS.contains(&command) => Ok(command),
        _ => bail!(
            "usage: myclient HOST:PORT {} [GAME] [options] < keys",
            COMMANDS.join("|")
        ),
    }
}
async fn run() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.get(1).is_some_and(|arg| arg == "discover") {
        let args = &a[2..];
        let (_grouped, args) = match args.split_last() {
            Some((flag, args)) if flag == "--grouped" => (true, args),
            _ => (false, args),
        };
        ensure!(
            args.len() <= 1,
            "usage: myclient discover [seconds] [--grouped]"
        );
        let seconds = args
            .first()
            .map(|s| s.parse::<u64>())
            .transpose()?
            .unwrap_or(3);
        let hosts = mygs_discovery::browse(Duration::from_secs(seconds)).await?;
        let output = serde_json::to_string_pretty(&hosts)?;
        println!("{output}");
        return Ok(());
    }
    if a.get(1).is_some_and(|arg| arg == "controllers") {
        // Host, certificate, credential and game come over stdin, never argv.
        ensure!(a.len() == 2, "usage: myclient controllers < bootstrap");
        return client_io::controllers_only::run().await;
    }
    command_line(&a)?;
    // Validate before credential I/O, controller opening, or any network launch.
    let options_start = if a[2] == "launch" { 4 } else { 3 };
    let options = a.get(options_start..).unwrap_or_default();
    let mut quality = ReceiverQuality::parse(options)?;
    let local = client_io::local_stream::is_local(&a[1]);
    if local {
        let rmem_max = client_io::local_stream::rmem_max();
        let unpaced = client_io::local_stream::unpaced_fits(rmem_max);
        eprintln!(
            "{} rmem_max={}",
            quality.local_stream(unpaced),
            rmem_max.unwrap_or(0)
        );
        client_io::local_stream::enable_stage_times();
        mss_player::enable_video_timing();
    }
    let window_options = mss_window::WindowOptions::parse(options)?;
    let take_over = options.iter().any(|option| option == "--take-over");
    let take_over_from = options
        .iter()
        .position(|option| option == "--take-over-from")
        .map(|index| -> Result<take_over::TakeOverFrom> {
            ensure!(
                take_over && a[2] == "launch",
                "--take-over-from requires a take-over launch"
            );
            let source = options
                .get(index + 1)
                .context("--take-over-from requires a value")?;
            serde_json::from_str(source).context("invalid take-over source")
        })
        .transpose()?;
    // Join (`join-v1`): the game and lead this device chose Join for.
    let join = options
        .iter()
        .position(|option| option == "--join")
        .map(|index| -> Result<take_over::TakeOverFrom> {
            ensure!(a[2] == "watch", "--join is for watch");
            let target = options.get(index + 1).context("--join requires a value")?;
            serde_json::from_str(target).context("invalid join target")
        })
        .transpose()?;
    // The member's certificate, this device's key and a self-stream's grant: stdin only.
    let keys: client_keys::Keys = client_keys::read(std::io::stdin().lock())?;
    let cert = client_keys::certificate(&keys.certificate)?;
    let me = keys.identity.identity()?;
    let credential = keys.grant.unwrap_or_default();
    if !credential.is_empty() {
        let address: std::net::SocketAddr = a[1].parse()?;
        ensure!(
            address.ip().is_loopback() && a[2] == "launch" && take_over,
            "a stream grant requires a loopback take-over"
        );
    }
    let arg = |name: &str| a.iter().position(|x| x == name).and_then(|i| a.get(i + 1));
    ensure!(
        arg("--dualsense-hid").is_none(),
        "in-process USB output was retired; use guarded --native-dualsense /dev/hidrawN"
    );
    // A viewer sends no input: no pads, no raw lane, and keyboard and mouse only once the
    // host says it leads (`client_io::watch`).
    let watching = a[2] == "watch";
    ensure!(
        !watching || a.iter().any(|arg| arg == "--play"),
        "watch needs --play"
    );
    let native_action = !watching
        && (matches!(a[2].as_str(), "launch" | "resume")
            || a.iter().any(|arg| arg == "--play")
            || arg("--record").is_some());
    let playback = a.iter().any(|x| x == "--play") || arg("--record").is_some();
    let stage = |stage| {
        if playback {
            client_io::connect_stages::begin(stage)
        }
    };
    stage(ConnectStage::ReachHost);
    let (endpoint, connection, receive_budget) =
        match connect_as_with_socket_info(a[1].parse()?, &cert, &me).await {
            Ok(connected) => connected,
            Err(error) => {
                stage(client_io::connect_stages::connect_failure(&error));
                return Err(error);
            }
        };
    stage(ConnectStage::PairingCheck);
    client_io::greet(&connection).await?;
    let req = |action| Request {
        version: 1,
        credential: credential.clone(),
        action,
    };
    // A capability probe keeps older hosts on the original single-response launch path, and
    // tells whether the host relays raw pads other than the DualSense (`raw_family::CAPABILITY`).
    let server = if playback || native_action || a[2] == "launch" {
        let status: Reply = request(&connection, &req(Action::Status)).await?;
        status.server_capabilities.unwrap_or_default()
    } else {
        Vec::new()
    };
    let raw_families = server.iter().any(|v| v == myinput::raw_family::CAPABILITY);
    // A selected DualSense input is forwarded natively (raw HID: gyro, adaptive
    // triggers, lights; plus its USB audio: speaker and HD haptics) unless
    // MYGS_NATIVE_DUALSENSE=0 asks for the generic gamepad path.
    let native_forced = arg("--native-dualsense").is_some();
    let native_path = arg("--native-dualsense").cloned().or_else(|| {
        (std::env::var("MYGS_NATIVE_DUALSENSE").as_deref() != Ok("0"))
            .then(|| {
                a.windows(2)
                    .filter(|w| w[0] == "--input")
                    .find_map(|w| dualsense_hidraw(&w[1]))
            })
            .flatten()
    });
    let mut native_hidraw = None;
    let mut native_controller = if let Some(path) = native_path.filter(|_| native_action) {
        let path = std::fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(path));
        match controller_relay::native_client::NativeClient::open_for_host(&path, raw_families)
            .await
        {
            Ok(native) => {
                eprintln!(
                    "MyGS input: forwarding DualSense natively via {}",
                    path.display()
                );
                native_hidraw = Some(path);
                Some(native)
            }
            Err(error) if native_forced => return Err(error),
            Err(error) => {
                eprintln!(
                    "MyGS input: native forwarding unavailable, using the standard controller path: {error:#}"
                );
                None
            }
        }
    } else {
        None
    };
    // Without --input the client finds every controller itself (SDL3), for a window only;
    // a wired DualSense, unless MYGS_NATIVE_DUALSENSE=0, takes the raw lane.
    let auto_pads = !watching
        && !a.iter().any(|x| x == "--input")
        && a.iter().any(|x| x == "--play")
        && arg("--record").is_none()
        && !a.iter().any(|x| x == "--headless-playback");
    // A wired DualSense plugged in during play takes the raw lane too, unless one failed here.
    let mut raw_hotplug =
        auto_pads && !native_forced && std::env::var("MYGS_NATIVE_DUALSENSE").as_deref() != Ok("0");
    if raw_hotplug && native_controller.is_none() {
        let found = controller_relay::native_client::candidates(
            std::path::Path::new("/sys/class/hidraw"),
            std::path::Path::new("/dev"),
        );
        for path in found {
            match controller_relay::native_client::NativeClient::open_for_host(&path, raw_families)
                .await
            {
                Ok(native) => {
                    native_controller = Some(native);
                    native_hidraw = Some(path);
                    break;
                }
                Err(error) => {
                    raw_hotplug = false;
                    eprintln!(
                        "MyGS input: {} not forwarded natively: {error:#}",
                        path.display()
                    )
                }
            }
        }
    }
    let mut pads = None;
    if auto_pads {
        let raw = native_controller.as_ref().zip(native_hidraw.as_deref());
        match controller_relay::pads::Pads::open(
            raw.map(|(native, path)| (native.offer(), path)),
            raw_hotplug,
        ) {
            Ok(mut found) => {
                if server.iter().any(|c| c == myinput::LAYOUTS_CAPABILITY) {
                    found.allow_layouts();
                }
                if server.iter().any(|c| c == myinput::TRACKPADS_CAPABILITY) {
                    found.allow_trackpads();
                }
                pads = Some(found)
            }
            Err(error) => eprintln!("MyGS input: controllers unavailable: {error:#}"),
        }
    }
    let controller_identity = native_controller
        .as_ref()
        .map(|controller| controller.identity().to_owned());
    let mut action = match a[2].as_str() {
        "list" => Action::List,
        "status" => Action::Status,
        "launch" => Action::Launch {
            take_over,
            take_over_from,
            preparation_progress: false,
            preparation_stages: false,
            game_ready_progress: false,
            update_progress: false,
            host_output: quality.host_output,
            stream_target: None,
            capture: CaptureMethod::Streamscope,
            launch_action: arg("--launch-action").cloned(),
            controllers: pads
                .as_ref()
                .map(controller_relay::pads::Pads::arrivals)
                .unwrap_or_default(),
            controller: native_controller
                .as_ref()
                .filter(|_| pads.is_none())
                .map(|controller| controller.offer()),
            game: a
                .get(3)
                .ok_or_else(|| anyhow::anyhow!("game id missing"))?
                .clone(),
        },
        "resume" => Action::Resume {
            controller_identity: controller_identity.clone(),
        },
        // The stream request is the watch (`client_io::watch::open`); this checks the host.
        "watch" => Action::Status,
        "close" => Action::Close,
        "disconnect" => Action::Disconnect,
        _ => bail!("unknown action"),
    };

    let seconds = arg("--hold").map(|s| s.parse::<u64>()).transpose()?;
    let mut inputs = vec![];
    for (index, value) in a.iter().enumerate() {
        if value == "--input" {
            inputs.push(
                a.get(index + 1)
                    .context("--input requires an evdev path")?
                    .clone(),
            );
        }
    }
    ensure!(
        inputs.len() <= 16,
        "at most 16 explicitly selected input devices"
    );
    if playback {
        mss_media::diagnostics::init();
    }
    let mut codec_choice = arg("--codec")
        .cloned()
        .or_else(|| {
            std::env::var("MYGS_STREAM_CODEC")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "auto".into());
    // Allowed, not required: HDR is used when this screen, the host and the game can.
    let mut hdr_screen_off = false;
    let mut hdr = match arg("--hdr").map(String::as_str) {
        Some("on") => true,
        None | Some("off") => false,
        _ => bail!("--hdr must be on or off"),
    };
    let mut capabilities = ClientCapabilities::default();
    // The playback display, for Current display and `resolution-follow-v1`'s `screen-WxH`.
    let screen = (a.iter().any(|arg| arg == "--play")
        && !a.iter().any(|arg| arg == "--headless-playback"))
    .then(|| mss_window::desktop_modes(None, window_options.monitor))
    .flatten();
    if (quality.width.is_none() || quality.height.is_none())
        && let Some((current, supported)) = screen.clone()
        && let Some([width, height]) =
            mss_transport::display::closest_resolution(current, supported)
    {
        quality.width.get_or_insert(width);
        quality.height.get_or_insert(height);
    }
    // The live player's receive task requests IDRs on reference loss.
    capabilities.keyframe_requests = playback && arg("--record").is_none();
    // A joined screen always fits the lead's picture with bars, whatever the saved choice.
    let aspect = if watching {
        Some(AspectMode::Fit)
    } else {
        quality.aspect
    };
    quality.apply(&mut capabilities);
    apply_launch_target(&mut action, &capabilities, aspect)?;
    capabilities.audio_codecs = vec![mss_audio::AudioCodec::Opus, mss_audio::AudioCodec::RawPcm];
    capabilities.controller_identity = controller_identity.clone();
    if server
        .iter()
        .any(|v| v == connection_test::SETTINGS_CAPABILITY)
        && playback
    {
        let reply: serde_json::Value =
            request(&connection, &req(Action::DeviceStreamGet {})).await?;
        if let Some(values) = reply["values"].as_object() {
            let overrides = device_stream::Overrides::from_values(values);
            if let Some((width, height)) = overrides.resolution {
                quality.width = Some(width);
                quality.height = Some(height);
            }
            quality.fps = overrides.fps.or(quality.fps);
            if quality.fps != quality.fps_millis.map(|millis| millis.div_ceil(1000)) {
                quality.fps_millis = None;
            }
            if let Some(codec) = overrides.codec {
                codec_choice = match codec {
                    None => "auto",
                    Some(mss_media::VideoCodec::H264) => "h264",
                    Some(mss_media::VideoCodec::Hevc) => "hevc",
                    Some(mss_media::VideoCodec::Av1) => "av1",
                }
                .into();
            }
            if let Some(bitrate) = overrides.bitrate {
                quality.bitrate_kbps = (bitrate > 0).then_some(bitrate * 1000);
            }
            hdr = overrides.hdr.unwrap_or(hdr);
            quality.apply(&mut capabilities);
            apply_launch_target(&mut action, &capabilities, aspect)?;
        }
    }
    // Only the live player plays surround; a recording stays stereo.
    let surround = if arg("--record").is_none() {
        quality.surround(&server, mss_player::output_channels)
    } else {
        None
    };
    capabilities.audio_channels = surround;
    if let (Some(channels), Action::Launch { host_output, .. }) = (surround, &mut action) {
        // No host output flags means both off, as the app always sends them.
        host_output
            .get_or_insert(HostOutput {
                show_local: false,
                local_audio: false,
                audio_channels: None,
            })
            .audio_channels = Some(channels);
    }
    let supports_preparation = server.iter().any(|v| v == launch_progress::CAPABILITY)
        && matches!(action, Action::Launch { .. });
    let supports_stages =
        supports_preparation && server.iter().any(|v| v == launch_progress::CAPABILITY_V2);
    let modern = server.iter().any(|v| v == mygs_host::quality::CAPABILITY);
    let route_reports = playback
        && modern
        && capabilities.adaptive_bitrate
        && server
            .iter()
            .any(|v| v == mygs_host::route_path::CAPABILITY);
    if route_reports {
        capabilities.route_tag = Some(
            mygs_host::route_path::tag(connection.remote_address(), None)
                .await
                .unwrap_or(0),
        );
    }
    let hdr_allowed = hdr;
    if playback {
        mss_player::set_decoder_choice(mss_player::DecoderChoice::parse(
            quality.decoder.as_deref().unwrap_or("auto"),
        )?)?;
        mss_player::set_zero_copy(mss_player::ZeroCopy::parse(
            quality.zero_copy.as_deref().unwrap_or("off"),
        )?);
        mss_window::set_options(window_options);
        if quality.background_pads != Some(false) {
            mss_window::allow_background_pads();
        }
        mss_player::set_presentation(mss_player::Presentation {
            vsync: mss_player::Vsync::parse(quality.vsync.as_deref().unwrap_or("auto"))?,
            vrr: quality.adaptive_sync.unwrap_or(false),
            stream_millihz: quality.fps_millis.or(quality.fps.map(|fps| fps * 1000)),
        });
        let requested = (codec_choice != "auto")
            .then(|| client_io::requested_codec(&codec_choice))
            .transpose()?;
        if modern {
            let recording = arg("--record").is_some();
            if hdr && !recording {
                // HDR needs a screen that shows it now; otherwise SDR.
                let mode = PlaybackWindowMode::parse(&a[options_start..]);
                let probed = (|| -> Result<()> {
                    // Closed right after the check: play() opens the real window, so nothing
                    // covers the app or holds input while the game prepares.
                    let window = mode.create_window(true, false)?.context("no display")?;
                    window.surface_lease()?.probe_hdr10()
                })();
                if let Err(cause) = probed {
                    mygs_library::log::line(
                        "video",
                        &format!("HDR is off on this screen, using SDR: {cause:#}"),
                    );
                    hdr = false;
                    hdr_screen_off = true;
                }
            }
            let (width, height, fps) = (
                capabilities.max_width,
                capabilities.max_height,
                capabilities.max_fps,
            );
            let (codecs, hdr_codecs) = tokio::task::spawn_blocking(move || {
                if !recording {
                    client_io::decoder_memory::recall();
                }
                let playable = |ten_bit: bool| {
                    let mut eligible = Vec::new();
                    for c in [
                        mss_media::VideoCodec::Av1,
                        mss_media::VideoCodec::Hevc,
                        mss_media::VideoCodec::H264,
                    ] {
                        if requested.is_some_and(|wanted| wanted != c)
                            || (ten_bit && c == mss_media::VideoCodec::H264)
                        {
                            continue;
                        }
                        // Recordings write the original compressed units without a display or decoder.
                        if recording {
                            eligible.push(c);
                            continue;
                        }
                        match mss_player::probe_decoder(c, width, height, fps, ten_bit) {
                            Ok(()) => eligible.push(c),
                            Err(err) => mygs_library::log::line(
                                "video",
                                &format!("receiver mode probe {c:?} ten_bit={ten_bit}: {err:#}"),
                            ),
                        }
                    }
                    eligible
                };
                let found = (
                    playable(false),
                    if hdr { playable(true) } else { Vec::new() },
                );
                client_io::decoder_memory::checked();
                found
            })
            .await?;
            ensure!(
                !codecs.is_empty() || !hdr_codecs.is_empty(),
                QualityRefusal::StreamDecoderUnavailable
            );
            hdr = !hdr_codecs.is_empty();
            let mut offer = mygs_host::quality::VideoOffer::from_codecs(&codecs, hdr);
            offer.hdr_hevc = hdr_codecs.contains(&mss_media::VideoCodec::Hevc);
            offer.hdr_av1 = hdr_codecs.contains(&mss_media::VideoCodec::Av1);
            // What the probe above actually decoded at this mode; never more than was measured.
            let software_chosen = quality.decoder.as_deref() == Some("software");
            let limit =
                client_io::decode_offer::probed_limit(watching, take_over, (width, height, fps));
            let verified = |codec, ten_bit| mygs_host::receiver_caps::DecoderReport {
                codec,
                ten_bit,
                max_width: limit.map(|l| l.0),
                max_height: limit.map(|l| l.1),
                max_fps: limit.map(|l| l.2),
                hardware: client_io::decode_offer::hardware(
                    software_chosen,
                    mss_player::software_only(codec),
                ),
            };
            capabilities.decoders = (!recording).then(|| {
                codecs
                    .iter()
                    .map(|&c| verified(c, false))
                    .chain(hdr_codecs.iter().map(|&c| verified(c, true)))
                    .collect()
            });
            // The stream reply names the mode; this lists everything the device can play.
            capabilities.codecs = codecs;
            for codec in hdr_codecs {
                if !capabilities.codecs.contains(&codec) {
                    capabilities.codecs.push(codec);
                }
            }
            capabilities.hdr = hdr;
            capabilities.preferred_codec = requested;
            if let Action::Launch { stream_target, .. } = &mut action {
                let target = stream_target.get_or_insert(StreamTarget {
                    width,
                    height,
                    fps,
                    aspect,
                    fullscreen: None,
                    hide_cursor: Some(true),
                    refresh_rate: None,
                    vrr: None,
                    follow_game: false,
                    screen: None,
                    quality: None,
                });
                offer.bitrate_kbps = capabilities.bitrate_kbps;
                offer.adaptive = capabilities.adaptive_bitrate;
                offer.route_tag = capabilities.route_tag;
                offer.decode =
                    client_io::decode_offer::summary(&server, capabilities.decoders.as_deref());
                target.quality = Some(offer);
            }
        } else {
            capabilities.adaptive_bitrate = false;
            hdr = false;
            if let Some(codec) = requested {
                capabilities.codecs = client_io::explicit_codec_capabilities(&codec_choice)
                    .await?
                    .codecs;
                capabilities.preferred_codec = Some(codec);
            }
        }
    }
    // Follow the game only to a host that takes it: older hosts refuse the field.
    if let Action::Launch {
        stream_target: Some(target),
        ..
    } = &mut action
    {
        target.follow_game = quality.follow_game == Some(true)
            && server
                .iter()
                .any(|cap| cap == mss_transport::FOLLOW_LAUNCH_CAPABILITY);
    }
    if let Action::Launch {
        preparation_progress,
        preparation_stages,
        game_ready_progress,
        update_progress,
        ..
    } = &mut action
    {
        *preparation_progress = supports_preparation;
        *preparation_stages = supports_stages;
        *game_ready_progress = supports_stages
            && server
                .iter()
                .any(|cap| cap == mss_transport::GAME_READY_PROGRESS_CAPABILITY);
        *update_progress = supports_stages
            && server
                .iter()
                .any(|cap| cap == mss_transport::LAUNCH_UPDATE_PROGRESS_CAPABILITY);
    }
    let stop = stop_on_signal()?;
    stage(ConnectStage::Launch);
    let reply: Reply = tokio::select! {
        _ = stopped(stop.clone()) => { connection.close(0u32.into(), b"game preparation cancelled"); bail!("Game preparation cancelled"); },
        result = async { Ok::<Reply, anyhow::Error>(if supports_preparation {
        launch_progress::request(&connection, &req(action), |phase, stages| {
            // One small JSON object per line, v2 as the host sent it. The desktop tracks
            // preparing separately from accepted.
            match stages {
                Some(frame) => println!("{}", serde_json::json!(frame)),
                None => println!("{}", serde_json::json!({"mygs_launch_progress":1,"phase":phase})),
            }
        }).await?
    } else if matches!(action, Action::Close) {
        client_io::exit::close(&connection, &credential).await?
    } else {
        request(&connection, &req(action)).await?
    }) } => result?,
    };
    // Launching the game this device left running takes it back instead of failing.
    let resumed = a[2] == "launch" && !reply.ok && reply.message == OWN_SESSION_RUNNING;
    let reply: Reply = if resumed {
        eprintln!("MyGS: this device's game is still running; resuming it.");
        let resume = Action::Resume {
            controller_identity: controller_identity.clone(),
        };
        request(&connection, &req(resume)).await?
    } else {
        reply
    };
    if !reply.ok
        && let Some(reason) = reply.error.as_ref().and_then(QualityRefusal::from_wire)
    {
        return Err(reason.into());
    }
    if let Some(capture) = &reply.capture {
        eprintln!("MyGS capture: {capture}");
    }
    use mygs_store_contract::codes;
    if !reply.ok
        && let Some(error) = &reply.error
        && matches!(
            error["code"].as_str(),
            Some(
                codes::GAME_WAITING
                    | codes::GAME_ON_OTHER_SCREEN
                    | codes::GAME_RUNNING_ELSEWHERE
                    | codes::HOST_BUSY
                    | codes::GAME_WINDOW_NEVER_SHOWN
                    | codes::GAME_FIRST_FRAME_MISSING
                    | codes::GAME_NOT_STARTED
            )
        )
    {
        println!(
            "{}",
            serde_json::json!({"ok":false,"message":reply.message,"error":error})
        );
    } else {
        println!("{}", serde_json::to_string_pretty(&reply)?);
    }
    if !reply.ok {
        bail!("host rejected request: {}", reply.message)
    }
    if a[2] == "launch"
        && !resumed
        && let Some(pads) = &mut pads
    {
        pads.launched(&reply.emulators);
    }
    let mut session_owned = matches!(a[2].as_str(), "launch" | "resume");
    let mut explicitly_closed = false;
    let mut close_error = None;
    let mut native_feedback_lifetime = None;
    let session_result: Result<()> = async {
        let live_format =
            client_io::decoder_failure::listed(&server, arg("--record").is_some());
        if playback {
            let window_mode = PlaybackWindowMode::parse(a.get(options_start..).unwrap_or_default());
            let cursor_apart = window_mode != PlaybackWindowMode::Headless
                && arg("--record").is_none()
                && client_io::cursor::offered(&server);
            if cursor_apart {
                capabilities.receiver_capabilities.push(mss_transport::cursor::CURSOR_APART_CAPABILITY.into());
            }
            // Preparation can take long enough for the receiver to switch networks.
            if route_reports {
                capabilities.route_tag=Some(mygs_host::route_path::tag(connection.remote_address(),None).await.unwrap_or(0));
            }
            if !server.iter().any(|capability| capability == FRACTIONAL_FPS_CAPABILITY) {
                capabilities.fps_millis = None;
            }
            if quality.ref_invalidation(&server) {
                capabilities.receiver_capabilities.push(REF_INVALIDATE_CAPABILITY.into());
            }
            if quality.intra_refresh(&server) {
                capabilities.receiver_capabilities.push(mss_transport::INTRA_REFRESH_CAPABILITY.into());
            }
            if live_format {
                capabilities.receiver_capabilities.push(mss_transport::LIVE_FORMAT_CAPABILITY.into());
            }
            if client_io::capture_fallback::listed(&server, !watching && server.iter().any(|c| c == "session-live-v1")) {
                capabilities.receiver_capabilities.push(mss_transport::CAPTURE_FALLBACK_CAPABILITY.into());
            }
            capabilities.receiver_capabilities.extend(client_io::resolution_follow::entries(
                &server,
                !watching && server.iter().any(|c| c == "session-live-v1"),
                screen.as_ref().map(|(current, _)| *current),
            ));
            capabilities.receiver_capabilities.extend(quality.packet_entry(&server));
            capabilities.receiver_capabilities.extend(quality.max_bitrate_entry());
            capabilities.receiver_capabilities.extend(mss_transport::media_aead_entries(quality.media_encryption.as_deref()));
            if server.iter().any(|c| c == mss_transport::HDR_METADATA_CAPABILITY) && arg("--record").is_none() {
                // The host picks among the listed codecs, so slices only when all decode in software.
                let software = capabilities.codecs.iter().all(|&c| mss_player::software_only(c));
                let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
                let entries = quality.decode_entries(
                    &capabilities.codecs,
                    mss_player::decodes_444,
                    mss_player::slice_wish(software, cores),
                );
                capabilities.receiver_capabilities.extend(entries);
            }
            let mut stream = serde_json::to_value(req(client_io::watch::open(watching, join.clone(), &server, capabilities)?))?;
            if !server.iter().any(|capability| capability == mss_transport::FEC_RS_CAPABILITY) {
                mss_transport::omit_fec_rs_field(&mut stream["action"]);
            }
            if !server.iter().any(|capability| capability == mss_transport::AUDIO_FEC_RS_CAPABILITY) {
                mss_transport::omit_audio_fec_field(&mut stream["action"]);
            }
            mss_transport::set_frame_timing_fields(
                &mut stream["action"],
                server.iter().any(|c| c == mss_transport::FRAME_TIMING_CAPABILITY),
                server.iter().any(|c| c == mss_transport::FRAME_TIMING_V2_CAPABILITY),
            );
            mss_transport::omit_unsupported_audio_stream_fields(&mut stream["action"], |name| server.iter().any(|c| c == name));
            mss_transport::omit_unsupported_receiver_fields(&mut stream["action"], |name| server.iter().any(|c| c == name));
            let stats_supported = server.iter().any(|capability| capability == STREAM_STATS_CAPABILITY);
            if !stats_supported {
                omit_stream_stats_fields(&mut stream["action"]);
            }
            let reply: Reply = serde_json::from_value(request_stream(
                &connection,
                stream,
                server.iter().any(|capability| capability == STREAM_DELIVERY_CAPABILITY),
            ).await?)?;
            if !reply.ok {
                if let Some(reason) = reply.error.as_ref().and_then(QualityRefusal::from_wire) {
                    return Err(reason.into());
                }
                bail!("stream rejected: {}", reply.message)
            }
            if let Some(capture) = &reply.capture {
                eprintln!("MyGS capture: {capture}");
            }
            session_owned = !watching;
            stage(ConnectStage::UdpMediaPath);
            let datagrams =
                MediaDatagrams::connect(&connection, reply.media_udp).await;
            if reply.media_udp.is_some() && datagrams.udp().is_none() {
                eprintln!("MyGS connect notice: {}", ConnectStage::UdpMediaPath.hint());
            }
            stage(ConnectStage::FirstFrame);
            mss_media::diagnostics::event(||serde_json::json!({"stage":"stream_reply","udp_receive_budget":receive_budget,"epoch":reply.session_id.as_ref().and_then(|s|epoch_for_session(s).ok()),"video":reply.video.as_ref().map(|v|serde_json::json!({"codec":v.codec,"width":v.width,"height":v.height,"fps":v.fps,"bitrate_kbps":v.bitrate_kbps,"container":v.container})),"adaptive_bitrate":reply.adaptive_bitrate,"capture_clock":reply.capture_clock,"audio_codec":reply.audio_codec}),None);
            // The app shows it on the Video codec row ("Auto (HEVC)").
            if let Some(video) = &reply.video {
                let codec = format!("{:?}", video.codec).to_ascii_lowercase();
                eprintln!("MyGS codec: {codec}");
            }
            if stream_matrix() {
                let video = reply.video.as_ref().context("missing matrix video mode")?;
                let codec = format!("{:?}", video.codec).to_ascii_lowercase();
                eprintln!("MyGS matrix_mode {codec} {}x{}@{}", video.width, video.height, video.fps);
            }
            let audio_codec = reply
                .audio_codec
                .context("stream audio codec negotiation missing")?;
            // The host answers with at most the layout this receiver asked for.
            let audio_layout = match reply.audio_channels {
                None => mss_audio::AudioLayout::Stereo,
                Some(channels) => mss_audio::AudioLayout::from_channels(channels)
                    .filter(|_| surround.is_some_and(|wanted| channels <= wanted))
                    .context("stream audio layout was not asked for")?,
            };
            ensure!(
                reply.capture_clock != Some(CaptureClockMode::Common)
                    || reply.audio_delay_samples.is_some(),
                "common-clock codec delay metadata missing"
            );
            let audio_frame_ms = reply.audio_frame_ms.unwrap_or(5);
            ensure!(mss_audio::FRAME_MS.contains(&audio_frame_ms), "invalid audio frame duration");
            if reply.audio_off == Some(true) {
                eprintln!("MyGS audio: off");
            }
            if reply.media_state == Some(MediaState::Starting) {
                eprintln!("MyGS stream accepted; waiting for the game to produce video.");
            }
            let codec = reply
                .video
                .as_ref()
                .context("stream codec negotiation missing")?
                .codec;
            // The host says which mode the game runs in: HDR only if this screen passed its check.
            let stream_hdr = reply.video.as_ref().is_some_and(|v| v.hdr);
            ensure!(!stream_hdr || hdr, QualityRefusal::StreamResumeMismatch);
            // Allowed but not used: say why in one line (the app owns the words).
            if hdr_allowed && !stream_hdr {
                eprintln!(
                    "MyGS picture: {}",
                    if hdr_screen_off { "hdr-screen-off" } else { "hdr-unavailable" }
                );
            }
            let hdr = stream_hdr;
            let session = reply
                .session_id
                .context("stream session generation missing")?;
            // Status names the screen's session; only a viewer's media carries its own epoch.
            let status_session = session.clone();
            let session = client_io::watch::session(session, reply.media_epoch.filter(|_| watching))?;
            let route_reports = route_reports && reply.adaptive_bitrate == Some(true);
            // Held for the stream turn; dropping it restores Wi-Fi on every exit path.
            let _wifi = (quality.wifi_guard.as_deref() != Some("off")).then(|| {
                let (guard, hint) = client_io::platform::tune_wifi();
                if let Some(hint) = hint {
                    eprintln!("MyGS: Wi-Fi power save and background scans stay on for this stream, which can drop a moment every few minutes ({hint})");
                }
                guard
            });
            // Aborted when this stream turn ends, which closes the relay and frees the device.
            let mut usb_forward = tokio::task::JoinSet::new();
            if let Some(bus_id) = arg("--forward-usb").filter(|_| !watching) {
                if client_io::usb_forward::supported(&server) {
                    let (connection, credential, bus_id) = (connection.clone(), credential.clone(), bus_id.clone());
                    usb_forward.spawn(async move {
                        if let Err(error) = client_io::usb_forward::run(connection, credential, bus_id).await {
                            eprintln!("MyGS USB: forwarding stopped: {error:#}");
                        }
                    });
                } else {
                    eprintln!("MyGS USB: USB forwarding is off on this host");
                }
            }
            let (route_epoch, mut route_epoch_rx) = tokio::sync::watch::channel(epoch_for_session(&session)?);
            let playback = play(
                &connection,
                PlaybackControl {
                    datagrams,
                    late_window: Duration::from_millis(u64::from(
                        quality.late_window_ms.unwrap_or(80),
                    )),
                    early_loss: quality.early_loss.unwrap_or(true),
                    delivery_reports: reply.adaptive_bitrate == Some(true) || reply.media_udp.is_some() || (stats_supported && quality.fec_adaptive == Some(true)),
                    request_recovery: quality.request_recovery(),
                    ref_invalidation: quality.ref_invalidation(&server),
                    stats_overlay: quality.stats_overlay.unwrap_or(false),
                    picture: reply.video.as_ref().map(|v| (v.width, v.height, v.fps)),
                    codec_reason: reply.codec_reason.clone(),
                    session: &session,
                    status_session: &status_session,
                    credential: &credential,
                    native: native_controller,
                    pads,
                    raw_input_proxy: a.iter().any(|arg| arg == "--raw-input-proxy"),
                    swap_face_buttons: quality.swap_face_buttons.unwrap_or(false),
                    swap_mouse_buttons: quality.swap_mouse_buttons.unwrap_or(false),
                    reverse_scroll: quality.reverse_scroll.unwrap_or(false),
                    pad_combos: if quality.pad_combos == Some(false) {
                        (0, 0)
                    } else {
                        let chord = |text: &Option<String>, default| {
                            client_io::pad_combos::chord(text.as_deref().unwrap_or(default))
                        };
                        (
                            chord(&quality.pad_leave, "start+select+lb+rb")?,
                            chord(&quality.pad_stats, "select+lb+rb+x")?,
                        )
                    },
                    background_pads: quality.background_pads.unwrap_or(true),
                    mute_unfocused: quality.mute_unfocused.unwrap_or(false),
                    text_input: !watching && server.iter().any(|capability| capability == myinput::TEXT_INPUT_CAPABILITY),
                    microphone: !watching && client_io::microphone::wanted(quality.microphone.unwrap_or(false), &server),
                    feedback_lifetime: &mut native_feedback_lifetime,
                    session_events: !watching && server.iter().any(|capability| capability == "session-live-v1"),
                    cursor_apart,
                    live_format,
                    audio_off: reply.audio_off == Some(true),
                    route_epoch: route_reports.then_some(route_epoch),
                    input_v2: server.iter().any(|capability| capability == myinput::INPUT_V2_CAPABILITY),
                    raw_families,
                    watch_only: watching,
                    stop: stop.clone(),
                },
                PlaybackFormat {
                    hdr,
                    video: codec,
                    audio: audio_codec,
                    audio_layout,
                    audio_frame_ms,
                    common_clock: reply.capture_clock == Some(CaptureClockMode::Common),
                    aspect: aspect.unwrap_or_default(),
                    window_mode,
                    audio_delay_samples: reply.audio_delay_samples.unwrap_or(0),
                    // A local stream crosses no network: Lowest latency whatever was chosen.
                    latency: match arg("--latency") {
                        _ if local => mss_player::LatencyProfile::Low,
                        Some(value) => mss_player::LatencyProfile::parse(value)?,
                        None => mss_player::LatencyProfile::Balanced,
                    },
                },
                arg("--record"),
                &inputs,
                seconds,
            );
            let result = if route_reports {
                let report = async {
                    loop {
                        let epoch = *route_epoch_rx.borrow_and_update();
                        tokio::select! {
                            _ = mygs_host::route_path::report_changes(&connection, epoch) => unreachable!("periodic route reports"),
                            changed = route_epoch_rx.changed() => {
                                if changed.is_err() { std::future::pending::<()>().await; }
                            }
                        }
                    }
                };
                tokio::select! {r=playback=>r, _=report=>unreachable!("periodic route reports")}
            } else {playback.await};
            if a.iter().any(|x| x == "--close-on-exit") {
                match client_io::exit::close(&connection, &credential).await {
                    Ok(_) => explicitly_closed = true,
                    Err(error) => close_error = Some(error),
                }
            }
            result?;
        } else if let Some(secs) = seconds {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(secs)) => {},
                _ = stopped(stop.clone()) => {},
                _ = connection.closed() => {},
            }
        }
        Ok(())
    }
    .await;
    if let Some(quinn::ConnectionError::ApplicationClosed(close)) = connection.close_reason()
        && let Some(device) = mss_transport::continued_on(&close.reason)
    {
        return Err(ContinuedOn(device).into());
    }
    let watchdog = session_result.as_ref().err().and_then(|error| {
        error
            .downcast_ref::<client_io::video_watchdog::Ended>()
            .map(|ended| ended.0)
    });
    let status_failed = session_result.as_ref().err().and_then(|error| {
        error
            .downcast_ref::<client_io::health::Failed>()
            .map(|failed| failed.1)
    });
    let lost = session_result
        .is_err()
        .then(|| connection.close_reason())
        .flatten()
        .as_ref()
        .and_then(client_io::exit::lost);
    // The host's own close reason comes before what this receiver concluded.
    let host_closed = match connection.close_reason() {
        Some(quinn::ConnectionError::ApplicationClosed(close)) if session_result.is_err() => {
            mss_transport::CloseReason::from_close(close.error_code.into_inner(), &close.reason)
        }
        _ => None,
    };
    if let Some(reason) = client_io::exit::end_reason(host_closed, watchdog, lost, status_failed) {
        eprintln!("MyGS end reason: {}", client_io::video_watchdog::id(reason));
    }
    // The host closing because the game ended is a clean end, however it ended: the app picks
    // the line and tone from the id above, never shows it as a failed session.
    let session_result = if host_closed.is_some_and(mss_transport::CloseReason::game_over) {
        Ok(())
    } else {
        session_result
    };
    if let Some(advice) = connection
        .close_reason()
        .as_ref()
        .and_then(client_io::exit::advice)
    {
        eprintln!("MyGS session ended: {advice}");
    }
    if session_owned && !explicitly_closed {
        match client_io::exit::disconnect(&connection, &credential).await {
            Ok(()) => {
                eprintln!("MyGS session departure acknowledged.")
            }
            Err(error) => eprintln!(
                "MyGS disconnect acknowledgement unavailable: {error}; host transport detection still applies."
            ),
        }
    }
    drop(native_feedback_lifetime);
    match watchdog {
        Some(reason) => {
            let (code, text) = reason.close_args();
            connection.close(code, text);
        }
        None => connection.close(0u32.into(), b"client disconnected"),
    }
    let _ = tokio::time::timeout(Duration::from_millis(500), endpoint.wait_idle()).await;
    session_result?;
    if let Some(error) = close_error {
        return Err(error);
    }
    Ok(())
}
struct SelectedInput {
    physical: PhysicalInput,
    touch: TouchReader,
    slot: Option<u8>,
    rumble: Option<PhysicalRumble>,
}
impl SelectedInput {
    fn read(&mut self, reads: &mut PadReads) -> Result<(Option<u8>, InputState)> {
        let events = self.physical.poll(512)?;
        let mut state = self.physical.snapshot()?;
        if let Some(slot) = self.slot {
            reads[usize::from(slot)] = Some(PadRead {
                at: Instant::now(),
                generation: 1,
            });
        }
        let direct = self.physical.is_touchscreen();
        for event in events {
            let kind = event.event_type().0;
            let code = event.code();
            let value = event.value();
            if kind == 2 {
                let target = match code {
                    0 => Some(&mut state.mouse_delta[0]),
                    1 => Some(&mut state.mouse_delta[1]),
                    6 => Some(&mut state.mouse_scroll[0]),
                    8 => Some(&mut state.mouse_scroll[1]),
                    _ => None,
                };
                // REL_HWHEEL_HI_RES and REL_WHEEL_HI_RES: the same scroll in 1/120 notches.
                if let 11 | 12 = code {
                    let hi = state.scroll_hi_res.get_or_insert([0, 0]);
                    let i = usize::from(code == 11);
                    hi[i] = hi[i]
                        .saturating_add(value)
                        .clamp(-myinput::MAX_HI_RES_SCROLL, myinput::MAX_HI_RES_SCROLL);
                }
                if let Some(target) = target {
                    *target = target.saturating_add(value).clamp(-32767, 32767);
                }
            }
            if direct {
                self.touch
                    .event(kind, code, value, self.physical.absolute_range(code));
            }
        }
        if direct {
            state.touches = self.touch.contacts();
        }
        Ok((self.slot, state))
    }
}
/// Decoder/file writes have independent bounded workers, so a stalled renderer never
/// blocks the 100Hz input lease-renewal loop or allocates an unbounded backlog.
struct StreamWriter {
    tx: Option<mpsc::Sender<(DecodedBuffer, tokio::sync::OwnedSemaphorePermit)>>,
    budget: std::sync::Arc<tokio::sync::Semaphore>,
    task: JoinHandle<Result<u64>>,
}
impl StreamWriter {
    fn start(
        mut output: Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
        mut timing: Option<tokio::fs::File>,
    ) -> Self {
        let (tx, mut rx) = mpsc::channel::<(DecodedBuffer, tokio::sync::OwnedSemaphorePermit)>(64);
        let budget = std::sync::Arc::new(tokio::sync::Semaphore::new(8 * 1024 * 1024));
        let task = tokio::spawn(async move {
            let mut count = 0u64;
            while let Some((data, _reservation)) = rx.recv().await {
                tokio::time::timeout(Duration::from_secs(1), output.write_all(&data.payload))
                    .await
                    .context("playback/recording stalled")??;
                if let Some(timing) = &mut timing {
                    let mut metadata = serde_json::to_vec(
                        &serde_json::json!({"offset":count,"length":data.payload.len(),"pts_ns":data.pts_ns}),
                    )?;
                    metadata.push(b'\n');
                    tokio::time::timeout(Duration::from_secs(1), timing.write_all(&metadata))
                        .await
                        .context("timing recorder stalled")??;
                }
                count += data.payload.len() as u64;
            }
            tokio::time::timeout(Duration::from_secs(1), output.shutdown())
                .await
                .context("playback shutdown stalled")??;
            if let Some(timing) = &mut timing {
                timing.flush().await?;
            }
            Ok(count)
        });
        Self {
            tx: Some(tx),
            budget,
            task,
        }
    }
    fn enqueue(&self, data: DecodedBuffer) -> Result<()> {
        let size: u32 = data.payload.len().try_into()?;
        let reservation = self
            .budget
            .clone()
            .try_acquire_many_owned(size)
            .context("output byte queue exceeds8MiB")?;
        self.tx
            .as_ref()
            .context("writer closed")?
            .try_send((data, reservation))
            .map_err(|error| anyhow::anyhow!("playback queue stalled/closed:{error}"))
    }
    async fn close(mut self) -> Result<u64> {
        self.tx.take();
        match tokio::time::timeout(Duration::from_secs(3), &mut self.task).await {
            Ok(result) => result.context("playback worker failed")?,
            Err(_) => {
                self.task.abort();
                let _ = (&mut self.task).await;
                bail!("playback worker did not stop")
            }
        }
    }
}
impl Drop for StreamWriter {
    fn drop(&mut self) {
        self.task.abort();
    }
}
struct PlaybackOutput {
    writers: Option<[StreamWriter; 2]>,
    live: Option<mss_player::LivePlayer>,
    processes: Vec<mss_media::OwnedProcess>,
    counts: [u64; 2],
    common_clock: bool,
}
impl PlaybackOutput {
    async fn start(
        format: &PlaybackFormat,
        record: Option<&String>,
        surface: Option<mss_window::SurfaceLease>,
    ) -> Result<Self> {
        ensure!(
            format.window_mode != PlaybackWindowMode::Headless
                || format.common_clock
                || record.is_some(),
            "headless legacy playback is unsupported; use Common playback or recording-only output"
        );
        let mut output = Self {
            writers: None,
            live: None,
            processes: vec![],
            counts: [0, 0],
            common_clock: format.common_clock,
        };
        if let Some(directory) = record {
            eprintln!("MyGS recording selected; live output disabled (recording-only mode).");
            let directory = PathBuf::from(directory);
            std::fs::create_dir_all(&directory)?;
            let open = |name: &str| {
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(directory.join(name))
            };
            let video = tokio::fs::File::from_std(open("video.ts")?);
            let audio = tokio::fs::File::from_std(open("audio.pcm")?);
            let vt = tokio::fs::File::from_std(open("video-timing.jsonl")?);
            let at = tokio::fs::File::from_std(open("audio-timing.jsonl")?);
            let metadata = serde_json::json!({"capture_clock":if format.common_clock{"common"}else{"legacy"},"pts_origin":if format.common_clock{"capture_pipeline_running_time"}else{"none_legacy_unsynchronized"},"pts_unit":"ns","video_codec":format.video,"video_payload_format":if format.common_clock && format.video==mss_media::VideoCodec::Av1{"obu"}else if format.common_clock{"annex_b"}else if format.video==mss_media::VideoCodec::Av1{"ivf"}else{"mpeg_ts"},"audio_wire_codec":format.audio,"audio_delay_samples":format.audio_delay_samples,"audio_output_format":"s16le","audio_sample_rate":48000,"audio_channels":2,"video_file":"video.ts","audio_file":"audio.pcm","video_timing":"video-timing.jsonl","audio_timing":"audio-timing.jsonl"});
            use std::io::Write;
            open("stream.json")?.write_all(&serde_json::to_vec_pretty(&metadata)?)?;
            output.writers = Some([
                StreamWriter::start(Box::new(video), Some(vt)),
                StreamWriter::start(Box::new(audio), Some(at)),
            ]);
        } else if format.common_clock {
            output.live = Some(if let Some(surface) = surface {
                if format.hdr {
                    mss_player::LivePlayer::start_hdr_with_window(
                        format.video,
                        surface,
                        format.latency,
                        format.audio_layout.channels() as u8,
                    )?
                } else {
                    mss_player::LivePlayer::start_with_window(
                        format.video,
                        surface,
                        format.latency,
                        format.audio_layout.channels() as u8,
                    )?
                }
            } else {
                mss_player::LivePlayer::start(
                    format.video,
                    format.latency,
                    format.audio_layout.channels() as u8,
                )?
            });
        } else {
            ensure!(
                format.aspect == AspectMode::Fit,
                "Fill and Stretch require Common playback; select Fit for legacy capture"
            );
            eprintln!(
                "MyGS legacy capture/playback uses independent clocks; A/V synchronization is not established."
            );
            let mut video = mss_media::spawn_video_decoder_with_fullscreen(
                format.window_mode == PlaybackWindowMode::Fullscreen,
            )?;
            let mut audio = mss_media::spawn_audio_decoder()?;
            output.writers = Some([
                StreamWriter::start(
                    Box::new(video.take_stdin().context("video decoder input")?),
                    None,
                ),
                StreamWriter::start(
                    Box::new(audio.take_stdin().context("audio decoder input")?),
                    None,
                ),
            ]);
            output.processes.push(video);
            output.processes.push(audio);
        }
        if let Some(player) = &mut output.live {
            player.set_aspect_mode(format.aspect);
        }
        Ok(output)
    }
    fn deliver(&mut self, packets: [Vec<DecodedBuffer>; 2]) -> Result<()> {
        for (index, buffers) in packets.into_iter().enumerate() {
            for buffer in buffers {
                ensure!(
                    !self.common_clock || buffer.pts_ns.is_some(),
                    "common-clock output cannot lose sourcePTS"
                );
                let length = buffer.payload.len() as u64;
                if let Some(writers) = &self.writers {
                    writers[index].enqueue(buffer)?;
                }
                self.counts[index] += length;
            }
        }
        Ok(())
    }
    fn check(&mut self) -> Result<bool> {
        self.live
            .as_mut()
            .map_or(Ok(false), |live| live.present_pending())
    }

    fn stats(&mut self) -> (Option<f64>, u64) {
        if let Some(live) = &mut self.live {
            (live.take_decode_average(), live.superseded_video_frames())
        } else {
            (None, 0)
        }
    }

    /// The game in an HDR stream draws HDR or SDR (`Reply::source_hdr`).
    fn set_source_hdr(&mut self, game_hdr: bool) -> Result<()> {
        self.live
            .as_mut()
            .map_or(Ok(()), |live| live.set_source_hdr(game_hdr))
    }

    fn set_cursor(
        &mut self,
        frame: Option<mss_window::CursorFrame<'_>>,
        redraw: bool,
    ) -> Result<()> {
        if let Some(live) = &mut self.live {
            live.set_cursor(frame, redraw)?;
        }
        Ok(())
    }

    fn set_stats_overlay(&mut self, text: &str, redraw: bool) -> Result<()> {
        if let Some(live) = &mut self.live {
            live.set_stats_overlay(text, redraw)?;
        }
        Ok(())
    }
    async fn close(&mut self, freezes: u64) -> Result<[u64; 2]> {
        let mut result = Ok(self.counts);
        if let Some([video, audio]) = self.writers.take() {
            let video = video.close().await;
            let audio = audio.close().await;
            result = video.and_then(|video| audio.map(|audio| [video, audio]));
        }
        if let Some(live) = &mut self.live {
            let audio = live.input().audio().stats();
            if stream_matrix() {
                let decoded = live.decoded_video_frames();
                let dropped = live.superseded_video_frames();
                eprintln!(
                    "MyGS matrix_play frames_decoded={decoded} frames_dropped={dropped} freezes={freezes}"
                );
            }
            eprintln!(
                "MyGS live player: video_frames={} superseded={} audio underruns={} trimmed_frames={} final_target={}ms device_period={}frames",
                live.rendered_video_frames(),
                live.superseded_video_frames(),
                audio.underruns,
                audio.trimmed_frames,
                audio.target_ms,
                audio.device_frames
            );
            if let Err(error) = live.stop()
                && result.is_ok()
            {
                result = Err(error);
            }
        }
        for process in &mut self.processes {
            if let Err(error) = process.shutdown().await
                && result.is_ok()
            {
                result = Err(error);
            }
        }
        result
    }
}
/// Test-only input generator (MYGS_INPUT_SELFTEST=<log path>): toggles the south
/// button every 100 ms and logs each transition's CLOCK_REALTIME, so the host's
/// kernel event timestamps give a client-to-host injection latency.
struct InputSelfTest {
    log: std::fs::File,
    start: Instant,
    pressed: bool,
}
impl InputSelfTest {
    fn from_env() -> Result<Option<Self>> {
        let Some(path) = std::env::var_os("MYGS_INPUT_SELFTEST") else {
            return Ok(None);
        };
        Ok(Some(Self {
            log: std::fs::File::create(path)?,
            start: Instant::now(),
            pressed: false,
        }))
    }
    fn apply(&mut self, state: &mut InputState) -> Result<()> {
        let pressed = (self.start.elapsed().as_millis() / 100) % 2 == 1;
        if pressed != self.pressed {
            self.pressed = pressed;
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
            use std::io::Write;
            writeln!(self.log, "{} {}", now.as_nanos(), u8::from(pressed))?;
        }
        if pressed {
            state.controller.buttons |= 1;
        } else {
            state.controller.buttons &= !1;
        }
        Ok(())
    }
}
/// Live receive path on a runtime worker thread: datagrams are reassembled,
/// Opus-decoded and handed to the player immediately (audio first), so audio
/// never waits behind SDL presentation or input polling on the main thread.
/// The physical DualSense hidraw node behind an evdev path, if it is one we can open.
/// Whether the raw relay accepts this device: a DualSense, DualSense Edge or DualShock 4
/// on USB or Bluetooth (`raw_family`).
fn relay_candidate(uevent: &str) -> bool {
    myinput::raw_family::uevent_pad(uevent).is_some()
}
fn dualsense_hidraw(event: &str) -> Option<String> {
    let event = std::fs::canonicalize(event).ok()?;
    let name = event.file_name()?.to_str()?;
    let device = std::path::PathBuf::from(format!("/sys/class/input/{name}/device/device"));
    let uevent = std::fs::read_to_string(device.join("uevent")).ok()?;
    if !relay_candidate(&uevent) {
        return None;
    }
    let hidraw = std::fs::read_dir(device.join("hidraw"))
        .ok()?
        .flatten()
        .next()?;
    let path = format!("/dev/{}", hidraw.file_name().to_str()?);
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .ok()?;
    Some(path)
}
/// Every raw state path, including focus neutralization, obeys lane admission.
fn write_raw_feedback_if_ready(
    raw_ready: bool,
    report: &[u8],
    write: impl FnOnce(&[u8]) -> Result<()>,
) -> Result<()> {
    if raw_ready { write(report) } else { Ok(()) }
}
#[cfg(test)]
mod raw_feedback_admission_tests {
    use super::*;
    /// The keys come over stdin only: the old `HOST.der CLIENT.json` argv is a usage error.
    #[test]
    fn identity_comes_from_stdin_only() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let old = args(&[
            "myclient",
            "10.0.0.2:47990",
            "/h/host.der",
            "/h/client.json",
            "status",
        ]);
        assert!(
            command_line(&old)
                .unwrap_err()
                .to_string()
                .starts_with("usage:")
        );
        let stdin = args(&["myclient", "10.0.0.2:47990", "-", "-", "launch", "g"]);
        assert!(command_line(&stdin).is_err());
        assert_eq!(
            command_line(&args(&["myclient", "10.0.0.2:47990", "status"])).unwrap(),
            "status"
        );
        assert_eq!(
            command_line(&args(&[
                "myclient",
                "10.0.0.2:47990",
                "launch",
                "g",
                "--play"
            ]))
            .unwrap(),
            "launch"
        );
    }

    #[test]
    fn raw_refusal_suppresses_focus_neutral_renewal_and_game_state_writes() {
        let neutral = myinput::rawhid::neutral_output_report();
        let mut game = neutral.clone();
        game[1] = 0xa0;
        let mut written = vec![];
        // Focus-loss neutral, unfocused lease renewal and ordinary game output.
        for report in [&neutral, &neutral, &game] {
            write_raw_feedback_if_ready(false, report, |state| {
                written.push(state.to_vec());
                Ok(())
            })
            .unwrap();
        }
        assert!(
            written.is_empty(),
            "typed fallback has the only output writer"
        );
        for report in [&neutral, &neutral, &game] {
            write_raw_feedback_if_ready(true, report, |state| {
                written.push(state.to_vec());
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(written, vec![neutral.clone(), neutral.clone(), game]);
        assert!(
            write_raw_feedback_if_ready(true, &neutral, |_| anyhow::bail!("write failed")).is_err()
        );
    }
}
/// Stats on or off from the window chord or a pad combo; the app hears it on stdout.
fn toggle_stats(
    visible: &mut bool,
    dirty: &mut bool,
    stats: &mut client_io::stream_stats::PlaybackStats,
    now: Instant,
) {
    *visible = !*visible;
    *dirty = true;
    stats.reset_sample(now);
    use std::io::Write;
    let mut output = std::io::stdout().lock();
    let event = serde_json::json!({"mygs_stats_overlay":1,"enabled":*visible});
    let _ = writeln!(output, "{event}").and_then(|()| output.flush());
}
fn apply_feedback(
    (slot, generation, feedback): client_io::TaggedFeedback,
    focused: bool,
    pads: &mut Option<controller_relay::pads::Pads>,
    selected: &mut [SelectedInput],
) -> Result<()> {
    if let Feedback::RawHid { .. } = &feedback {
        bail!("native HID output must use the ordered reliable stream");
    }
    if !focused && !matches!(feedback, Feedback::LayoutMotion) {
        return Ok(());
    }
    if let Some(pads) = pads {
        pads.feedback(slot, generation, &feedback);
    } else if matches!(generation, None | Some(1))
        && matches!(feedback, Feedback::Rumble { .. })
        && let Some(rumble) = selected
            .iter_mut()
            .find(|input| input.slot == Some(slot))
            .and_then(|input| input.rumble.as_mut())
    {
        rumble.apply(&feedback)?;
    }
    Ok(())
}
#[allow(clippy::too_many_arguments)]
fn spawn_live_media(
    connection: quinn::Connection,
    mut datagrams: MediaDatagrams,
    mut rx: Reassembler,
    mut media: SessionMedia,
    input: mss_player::LiveInput,
    feedback: mpsc::Sender<client_io::TaggedFeedback>,
    mut stop: tokio::sync::watch::Receiver<bool>,
    speaker: tokio::sync::watch::Receiver<Option<std::sync::Arc<ControllerAudioOutput>>>,
    mut events: Option<mpsc::Receiver<StreamFormat>>,
    route_epoch: Option<tokio::sync::watch::Sender<u64>>,
    request_recovery: bool,
    delivery_reports: bool,
    stats_output: tokio::sync::watch::Sender<(StreamNetworkStats, Option<StreamFormat>)>,
    progress: std::sync::Arc<[std::sync::atomic::AtomicU64; 2]>,
) -> JoinHandle<Result<(SessionMedia, [u64; 2])>> {
    tokio::spawn(async move {
        let mut counts = [0u64; 2];
        let mut collector = StreamStats::default();
        let stats = std::env::var_os("MYGS_AUDIO_STATS").is_some();
        if stream_matrix() {
            media.matrix = Some(mss_transport::matrix_rx::MatrixRx::new(Instant::now()));
        }
        let (mut last_datagram, mut max_datagram_gap) = (None::<Instant>, Duration::ZERO);
        let mut udp_blocked_shown = false;
        let (mut last_tick, mut max_tick_gap, mut window) =
            (Instant::now(), Duration::ZERO, Instant::now());
        let mut tick = tokio::time::interval(Duration::from_millis(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut receive_times = client_io::local_stream::ReceiveTimes::default();
        let mut keyframe_requested: Option<Instant> = None;
        let mut decoder_restarts = 0;
        let mut control_sequence = 0u64;
        // Game metric keys this client shows (`MYGS_METRIC_KEYS=game_fps,frame_time_ms`; empty
        // for none). Unset sends nothing, so the host treats the client as showing the default
        // pair. Datagrams may be lost, so the list is repeated every 2 s.
        let metric_payload = match std::env::var("MYGS_METRIC_KEYS") {
            Ok(list) => match encode_metric_keys(
                &list
                    .split(',')
                    .filter(|k| !k.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            ) {
                Ok(payload) => Some(payload),
                Err(error) => {
                    eprintln!("myclient: ignoring MYGS_METRIC_KEYS: {error:#}");
                    None
                }
            },
            Err(_) => None,
        };
        let mut metrics_sent: Option<Instant> = None;
        let deliver =
            |media: &mut SessionMedia, counts: &mut [u64; 2], now: Instant| -> Result<()> {
                let [video, audio] = media.drain_timed(now)?;
                for buffer in audio {
                    buffer.pts_ns.context("live playback requires source PTS")?;
                    counts[1] += buffer.payload.len() as u64;
                    input.push_audio(&buffer.payload)?;
                }
                for buffer in video {
                    let pts = buffer.pts_ns.context("live playback requires source PTS")?;
                    counts[0] += buffer.payload.len() as u64;
                    input.push_video(buffer.payload, pts)?;
                }
                Ok(())
            };
        loop {
            tokio::select! {
                biased;
                _ = stop.changed() => break,
                format = async { events.as_mut().unwrap().recv().await }, if events.is_some() => {
                    if let Some(format) = format {
                        if receive_stream_format(&mut media, &mut rx, format, route_epoch.as_ref())? {
                            // The player rebuilds its decoder; the restart then asks for a key frame.
                            if let Some(codec) = format.codec {
                                input.change_codec(codec, format.hdr)?;
                                eprintln!("MyGS stream codec: {codec:?}");
                            }
                            if let Some(udp) = datagrams.udp() {
                                udp.reset_delivery_window();
                            }
                            if request_recovery {
                                keyframe_requested = request_recovery_keyframe(&connection, &mut media, &mut control_sequence)?;
                            }
                            metrics_sent = None;
                        }
                    } else {
                        events = None;
                    }
                }
                data = datagrams.read(&connection, &mut rx) => {
                    let (now, frame) = data?;
                    if let Some(last) = last_datagram { max_datagram_gap = max_datagram_gap.max(now.duration_since(last)); }
                    last_datagram = Some(now);
                    match frame {
                        Some(frame) if mss_transport::is_udp_blocked_notice(&frame) => {
                            if !std::mem::replace(&mut udp_blocked_shown, true) {
                                client_io::stream_stats::UDP_BLOCKED.store(true, std::sync::atomic::Ordering::Relaxed);
                                eprintln!("MyGS media notice: {}: {}", mss_transport::UDP_BLOCKED_CODE, mss_transport::UDP_BLOCKED_TEXT);
                            }
                        }
                        Some(frame) if frame.kind == MediaKind::ControllerAudio => {
                            // Release the watch read lock before a brief PCM buffer wait,
                            // so sink replacement on the input tick never waits behind it.
                            let output = speaker.borrow().clone();
                            if frame.epoch == media.input_epoch()
                                && let Some(output) = output.as_ref()
                                    && let Err(error) = output.push(&frame.payload)
                                {
                                    eprintln!("MyGS controller audio: {error:#}");
                                }
                        }
                        Some(frame) => {
                            if let Some(fb) = datagrams.accept(&mut media, frame, now)? {
                                let _ = feedback.try_send(fb);
                            }
                            deliver(&mut media, &mut counts, now)?;
                        }
                        None => {}
                    }
                }
                _ = tick.tick() => {
                    let now = Instant::now();
                    max_tick_gap = max_tick_gap.max(now.duration_since(last_tick));
                    last_tick = now;
                    if stats && now.duration_since(window) >= Duration::from_secs(1) {
                        eprintln!("MyGS receive stats: max_datagram_gap={:.1}ms max_task_tick_gap={:.1}ms", max_datagram_gap.as_secs_f64()*1000., max_tick_gap.as_secs_f64()*1000.);
                        if let Some(clears) = speaker.borrow().as_ref().and_then(|output| output.take_clears()) { eprintln!("MyGS controller audio stats: queue_clears={clears}"); }
                        window = now; max_datagram_gap = Duration::ZERO; max_tick_gap = Duration::ZERO;
                    }
                    if let Some(line) = receive_times.take(now) {
                        eprintln!("{line}");
                    }
                    rx.expire(now);
                    deliver(&mut media, &mut counts, now)?;
                    let repairs = media.repaired_video_frames();
                    if let Some(line) = media.matrix.as_mut().and_then(|matrix| matrix.sample(now, repairs, datagrams.udp(), false)) {
                        eprintln!("MyGS {line}");
                    }
                }
            }
            for (shared, count) in progress.iter().zip(counts) {
                shared.store(count, std::sync::atomic::Ordering::Relaxed);
            }
            if let Some(sample) = datagrams.sample(
                &mut media,
                &connection,
                delivery_reports,
                &mut collector,
                Instant::now(),
            )? {
                let sample = StreamNetworkStats {
                    capture_ms: rx.take_capture_time_ms(),
                    host_ms: rx.take_host_time_ms(),
                    ..sample
                };
                stats_output.send_replace((sample, media.stream_format()));
            }
            // A rebuilt decoder starts from nothing: gate and ask for a key frame.
            if input.decoder_restarts() != decoder_restarts {
                decoder_restarts = input.decoder_restarts();
                media.decoder_restarted();
                if request_recovery {
                    keyframe_requested =
                        request_recovery_keyframe(&connection, &mut media, &mut control_sequence)?;
                }
            }
            // Lost video references: ask for an IDR now and every 100 ms until
            // one arrives (requests are datagrams and may themselves be lost).
            if request_recovery
                && media.needs_keyframe()
                && keyframe_requested.is_none_or(|at| at.elapsed() >= Duration::from_millis(100))
            {
                keyframe_requested =
                    request_recovery_keyframe(&connection, &mut media, &mut control_sequence)?;
            } else if !media.needs_keyframe() {
                keyframe_requested = None;
            }
            if let Some(payload) = &metric_payload
                && metrics_sent.is_none_or(|at| at.elapsed() >= Duration::from_secs(2))
                && let Ok(mtu) = connection
                    .max_datagram_size()
                    .context("datagrams unavailable")
            {
                metrics_sent = Some(Instant::now());
                for part in fragment_epoch(
                    MediaKind::Control,
                    media.epoch(),
                    control_sequence,
                    payload,
                    mtu.min(1200),
                )? {
                    connection.send_datagram(part)?;
                }
                control_sequence += 1;
            }
        }
        let repairs = media.repaired_video_frames();
        if let Some(line) = media
            .matrix
            .as_mut()
            .and_then(|matrix| matrix.sample(Instant::now(), repairs, datagrams.udp(), true))
        {
            eprintln!("MyGS {line}");
        }
        Ok((media, counts))
    })
}

/// Test hook for an outside test driver.
fn stream_matrix() -> bool {
    std::env::var_os("MYGS_STREAM_MATRIX").is_some()
}

/// Request an IDR for the current epoch and count it for the matrix when it was sent.
fn request_recovery_keyframe(
    connection: &quinn::Connection,
    media: &mut SessionMedia,
    sequence: &mut u64,
) -> Result<Option<Instant>> {
    let before = *sequence;
    // With reference invalidation the lost frames are named and no keyframe is needed.
    let payload = media.lost_frames().map_or_else(
        || vec![CONTROL_KEYFRAME],
        |(first, last)| encode_frames_lost(first, last),
    );
    let requested = send_control(connection, media.epoch(), sequence, &payload)?;
    if *sequence != before
        && let Some(matrix) = &mut media.matrix
    {
        matrix.requested_keyframe();
    }
    Ok(requested)
}

fn request_keyframe(
    connection: &quinn::Connection,
    epoch: u64,
    sequence: &mut u64,
) -> Result<Option<Instant>> {
    send_control(connection, epoch, sequence, &[CONTROL_KEYFRAME])
}

fn send_control(
    connection: &quinn::Connection,
    epoch: u64,
    sequence: &mut u64,
    payload: &[u8],
) -> Result<Option<Instant>> {
    if std::env::var_os("MYGS_NO_KEYFRAME_SEND").is_none()
        && let Some(mtu) = connection.max_datagram_size()
    {
        for part in fragment_epoch(MediaKind::Control, epoch, *sequence, payload, mtu.min(1200))? {
            connection.send_datagram(part)?;
        }
        *sequence += 1;
    }
    Ok(Some(Instant::now()))
}
fn send_native_input(
    connection: &quinn::Connection,
    epoch: u64,
    sequence: u64,
    report: &[u8],
) -> Result<()> {
    myinput::rawhid::validate_raw_input(report)?;
    for packet in fragment_epoch(
        MediaKind::HidInput,
        epoch,
        sequence,
        report,
        connection
            .max_datagram_size()
            .context("native input datagrams unavailable")?
            .min(1200),
    )? {
        connection.send_datagram(packet)?;
    }
    Ok(())
}
fn send_input(
    connection: &quinn::Connection,
    session: &str,
    sequence: u64,
    state: InputState,
) -> Result<()> {
    state.validate()?;
    let bytes = serde_json::to_vec(&InputEnvelope {
        session_id: session.into(),
        sequence,
        state,
    })?;
    ensure!(
        bytes.len() <= myinput::MAX_INPUT_PACKET_BYTES,
        "input exceeds packet budget"
    );
    let mtu = connection
        .max_datagram_size()
        .context("host does not accept datagrams")?;
    for part in fragment(MediaKind::Input, sequence, &bytes, mtu.min(1200))? {
        connection.send_datagram(part)?;
    }
    Ok(())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlaybackWindowMode {
    Fullscreen,
    Windowed,
    Headless,
}
impl PlaybackWindowMode {
    fn parse(options: &[String]) -> Self {
        if options.iter().any(|arg| arg == "--headless-playback") {
            Self::Headless
        } else if options.iter().any(|arg| arg == "--windowed") {
            Self::Windowed
        } else {
            Self::Fullscreen
        }
    }
    fn create_window(
        self,
        common_clock: bool,
        recording: bool,
    ) -> Result<Option<mss_window::Window>> {
        // Legacy playback owns its ffplay window. Headless/recording never initialize SDL.
        if !common_clock || recording || self == Self::Headless {
            return Ok(None);
        }
        Ok(Some(mss_window::Window::with_fullscreen(
            "MyGS",
            1280,
            720,
            self == Self::Fullscreen,
        )?))
    }
}
struct PlaybackFormat {
    hdr: bool,
    video: mss_media::VideoCodec,
    audio: mss_audio::AudioCodec,
    audio_layout: mss_audio::AudioLayout,
    audio_frame_ms: u8,
    common_clock: bool,
    window_mode: PlaybackWindowMode,
    aspect: AspectMode,
    audio_delay_samples: u32,
    latency: mss_player::LatencyProfile,
}
struct PlaybackControl<'a> {
    datagrams: MediaDatagrams,
    late_window: Duration,
    early_loss: bool,
    delivery_reports: bool,
    stats_overlay: bool,
    picture: Option<(u32, u32, u32)>,
    /// Why the host's automatic chose the codec, shown beside it in the stats.
    codec_reason: Option<String>,
    request_recovery: bool,
    /// Report lost frames in place of keyframe requests (the host lists `ref-invalidate-v1`).
    ref_invalidation: bool,
    session: &'a str,
    /// The session id the host's Status reports, which the health check compares.
    status_session: &'a str,
    credential: &'a StreamGrant,
    native: Option<controller_relay::native_client::NativeClient>,
    /// Controllers found without --input; `native` is then the raw lane among them.
    pads: Option<controller_relay::pads::Pads>,
    raw_input_proxy: bool,
    swap_face_buttons: bool,
    swap_mouse_buttons: bool,
    reverse_scroll: bool,
    /// The Leave and Stats chords (`pad_combos::chord`); 0 is off.
    pad_combos: (u32, u32),
    /// Controllers stay live while the window is not focused; keyboard and mouse never do.
    background_pads: bool,
    mute_unfocused: bool,
    /// The host types pasted text (it lists `text-input-v1`).
    text_input: bool,
    /// `streaming.microphone` is on and the host lists `microphone-v1`.
    microphone: bool,
    feedback_lifetime: &'a mut Option<client_io::exit::NativeFeedbackDrain>,
    session_events: bool,
    /// The host lists `cursor-apart-v1`: a window draws the host's cursor while absolute.
    cursor_apart: bool,
    /// This receiver listed `live-format-v1`: the host changes codec in the running stream.
    live_format: bool,
    /// The host sends no audio (Stream audio off).
    audio_off: bool,
    route_epoch: Option<tokio::sync::watch::Sender<u64>>,
    /// The host takes hi-res scroll totals and an absolute pointer (it lists `input-v2`).
    input_v2: bool,
    /// The host lists `raw_family::CAPABILITY`: pads other than the DualSense go raw too.
    raw_families: bool,
    /// A viewer (`client_io::watch`): no input is sent.
    watch_only: bool,
    /// From `stop_on_signal`: a stop asked for before the loop runs still ends it.
    stop: tokio::sync::watch::Receiver<bool>,
}

/// SIGINT or SIGTERM, listened for once from here on, so a cancel that lands between two
/// phases (stream setup after the launch reply) is kept instead of lost.
fn stop_on_signal() -> Result<tokio::sync::watch::Receiver<bool>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let (sender, receiver) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
        sender.send_replace(true);
    });
    Ok(receiver)
}

/// Resolves once a stop was asked for, also one asked for earlier; never if none can come.
async fn stopped(mut stop: tokio::sync::watch::Receiver<bool>) {
    if stop.wait_for(|stop| *stop).await.is_err() {
        std::future::pending::<()>().await;
    }
}

async fn read_stream_formats(
    connection: quinn::Connection,
    credential: StreamGrant,
    events: mpsc::Sender<StreamFormat>,
    capture: mpsc::Sender<client_io::capture_fallback::Status>,
    resolution: mpsc::Sender<client_io::resolution_follow::Status>,
) -> Result<()> {
    let mut recv = tokio::time::timeout(CONTROL_TIMEOUT, async {
        let (mut send, mut recv) = connection.open_bi().await?;
        write_json(
            &mut send,
            &Request {
                version: 1,
                credential,
                action: Action::SessionEvents {},
            },
        )
        .await?;
        send.finish()?;
        let reply: Reply = decode_reply(read_json(&mut recv).await?)?;
        ensure!(reply.ok, "host refused the session event subscription");
        Ok::<_, anyhow::Error>(recv)
    })
    .await??;
    while let Some(value) = read_event_json_or_end::<serde_json::Value>(&mut recv).await? {
        match client_io::capture_fallback::status(&value) {
            Some(Ok(status)) => {
                if capture.send(status).await.is_err() {
                    break;
                }
                continue;
            }
            Some(Err(error)) => {
                eprintln!("MyGS capture status ignored: {error:#}");
                continue;
            }
            None => {}
        }
        match client_io::resolution_follow::status(&value) {
            Some(Ok(status)) => {
                if resolution.send(status).await.is_err() {
                    break;
                }
                continue;
            }
            Some(Err(error)) => {
                eprintln!("MyGS resolution status ignored: {error:#}");
                continue;
            }
            None => {}
        }
        // Geometry and rate; a host this receiver listed `live-format-v1` to adds the
        // codec and the HDR mode.
        ensure!(
            value
                .as_object()
                .is_some_and(|event| (5..=7).contains(&event.len())),
            "invalid session event"
        );
        let format = serde_json::from_value(value)?;
        if events.send(format).await.is_err() {
            break;
        }
    }
    Ok(())
}

fn receive_stream_format(
    media: &mut SessionMedia,
    rx: &mut Reassembler,
    format: StreamFormat,
    route_epoch: Option<&tokio::sync::watch::Sender<u64>>,
) -> Result<bool> {
    if !media.apply_stream_format(rx, format, Instant::now())? {
        return Ok(false);
    }
    let format = media
        .stream_format()
        .context("missing live stream format")?;
    if let Some(route_epoch) = route_epoch {
        route_epoch.send_replace(format.epoch);
    }
    mss_media::diagnostics::event(
        || {
            serde_json::json!({
                "stage":"stream_format", "epoch":format.epoch,
                "video":{"width":format.width,"height":format.height,"fps":format.fps}
            })
        },
        None,
    );
    eprintln!(
        "MyGS stream format: {}x{} at {} fps",
        format.width, format.height, format.fps
    );
    Ok(true)
}

async fn play(
    connection: &quinn::Connection,
    control: PlaybackControl<'_>,
    format: PlaybackFormat,
    record: Option<&String>,
    input_paths: &[String],
    seconds: Option<u64>,
) -> Result<()> {
    let session = control.session;
    // Input names the screen's session; a joined screen's media carries its own epoch.
    let input_session = if control.watch_only {
        control.status_session
    } else {
        session
    };
    let mut lead = !control.watch_only;
    let mut role_updates_open = true;
    let mut source_hdr_updates_open = true;
    if control.watch_only {
        eprintln!("MyGS role: joined");
    }
    let mut window = format
        .window_mode
        .create_window(format.common_clock, record.is_some())?;
    let mut picture_size = control.picture.map(|(w, h, _)| (w, h));
    if control.input_v2
        && let Some(window) = &mut window
    {
        window.allow_absolute(picture_size, format.aspect);
    }
    let (mut native_controller, mut pads) = (control.native, control.pads);
    let control_raw_families = control.raw_families;
    if control.input_v2
        && let Some(pads) = &mut pads
    {
        pads.allow_all_slots();
    }
    if window.is_none() && pads.is_some() {
        // Found controllers are only read through a focused window.
        (native_controller, pads) = (None, None);
    }
    ensure!(
        window.is_some()
            || control.raw_input_proxy
            || (input_paths.is_empty() && native_controller.is_none()),
        "headless, recording, and legacy input forwarding require explicit --raw-input-proxy; legacy playback has no scoped input window"
    );
    let mut physical = vec![];
    let mut arrivals = Vec::new();
    let first_slot = usize::from(native_controller.is_some());
    let slot_limit = if control.input_v2 {
        myinput::MAX_CONTROLLER_SLOTS
    } else {
        myinput::LEGACY_CONTROLLER_SLOTS
    };
    let mut seen_paths = std::collections::HashSet::new();
    for path in input_paths {
        let canonical = std::fs::canonicalize(path)?;
        ensure!(
            seen_paths.insert(canonical.clone()),
            "duplicate input device selected"
        );
        let input =
            PhysicalInput::open(path).with_context(|| format!("open selected input {path}"))?;
        ensure!(
            input.is_gamepad() || control.raw_input_proxy,
            "raw desktop evdev capture requires explicit --raw-input-proxy; normal Common playback uses its focused SDL window"
        );
        eprintln!(
            "MyGS input: {path} {:?}{}",
            input.name(),
            if input.is_gamepad() { " (gamepad)" } else { "" }
        );
        let (slot, rumble) = if input.is_gamepad() {
            if native_controller.as_ref().is_some_and(|native| {
                dualsense_hidraw(path)
                    .is_some_and(|hidraw| std::path::Path::new(&hidraw) == native.path())
            }) {
                continue;
            }
            let slot = first_slot + arrivals.len();
            if slot >= slot_limit {
                eprintln!("MyGS input: host controller slot limit reached");
                continue;
            }
            let slot = slot as u8;
            let rumble = PhysicalRumble::open(path).ok();
            use sha2::{Digest, Sha256};
            arrivals.push(myinput::ControllerArrival {
                slot,
                generation: 1,
                kind: myinput::ControllerType::Generic,
                identity: format!(
                    "{:x}",
                    Sha256::digest(canonical.as_os_str().as_encoded_bytes())
                ),
                capabilities: myinput::ArrivalCapabilities {
                    motion: false,
                    touchpad: false,
                    rumble: rumble.is_some(),
                    trigger_rumble: false,
                    lights: false,
                    battery: false,
                    paddles: 0,
                    trackpads: 0,
                },
                raw: None,
            });
            (Some(slot), rumble)
        } else {
            (None, None)
        };
        physical.push(SelectedInput {
            physical: input,
            touch: TouchReader::default(),
            slot,
            rumble,
        });
    }
    if !arrivals.is_empty() {
        let ask = Request {
            version: 1,
            credential: control.credential.clone(),
            action: Action::Controllers { arrivals },
        };
        let seated = match request::<_, Reply>(connection, &ask).await {
            Ok(reply) if reply.ok => reply.emulators,
            Ok(reply) => {
                eprintln!(
                    "MyGS input: host refused selected controllers: {}",
                    reply.message
                );
                Vec::new()
            }
            Err(error) => {
                eprintln!("MyGS input: selected controllers could not be announced: {error:#}");
                Vec::new()
            }
        };
        physical.retain(|input| {
            input
                .slot
                .is_none_or(|slot| seated.iter().any(|(seated_slot, _)| *seated_slot == slot))
        });
    }
    let surface = window
        .as_ref()
        .map(mss_window::Window::surface_lease)
        .transpose()?;
    let mut output = PlaybackOutput::start(&format, record, surface).await?;
    let mut media = SessionMedia::for_codec(epoch_for_session(session)?, format.video)
        .with_late_window(control.late_window)
        .with_early_loss(control.early_loss)
        .with_audio_layout(format.audio_layout)
        .with_audio_frame(format.audio_frame_ms)
        .with_audio_codec(format.audio)?
        .with_audio_delay_samples(format.audio_delay_samples)?;
    media.delivery = Some(DeliveryWindow::new(Instant::now()));
    media.ref_invalidation = control.ref_invalidation;
    let mut stats_visible = control.stats_overlay && window.is_some();
    let mut stats_dirty = stats_visible;
    let mut input_latency = InputLatency::default();
    let mut presentation_stats = client_io::stream_stats::PlaybackStats::new();
    let mut collector = StreamStats::default();
    let mut network_stats = StreamNetworkStats::default();
    let (stats_tx, stats_rx) = tokio::sync::watch::channel((network_stats, None));
    if format.common_clock {
        media = media.require_source_timestamps();
    }
    if let Some(native) = &mut native_controller {
        native.begin_attachment()?;
    }
    let mut health = client_io::health::SessionHealth::start(
        connection.clone(),
        control.credential.clone(),
        control.status_session.into(),
    );
    let epoch = epoch_for_session(session)?;
    let mut native_rx = if native_controller.is_some() {
        let (lifetime, receive) =
            client_io::exit::NativeFeedbackDrain::start(connection.clone(), epoch);
        *control.feedback_lifetime = Some(lifetime);
        receive
    } else {
        mpsc::channel::<Result<Vec<u8>>>(1).1
    };
    let mut focused = window.as_ref().is_none_or(mss_window::Window::is_focused);
    let mut native_resume_after = Instant::now();
    let mut desktop = mss_window::Snapshot::default();
    let mut neutral_renewed = Instant::now();
    let mut rx = Reassembler::default();
    if let Some(observer) = client_io::diagnostic_observer() {
        rx.observe(observer);
    }
    // Input is sampled every 1 ms and sent as soon as it changes (plus a 10 ms
    // keepalive that renews the host lease), not on a 10 ms snapshot cadence.
    // MYGS_INPUT_LEGACY=1 restores the old 10 ms snapshot cadence for A/B tests.
    let legacy_input = std::env::var_os("MYGS_INPUT_LEGACY").is_some();
    let mut tick = tokio::time::interval(Duration::from_millis(if legacy_input { 10 } else { 1 }));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_input: Option<InputState> = None;
    let mut input_selftest = InputSelfTest::from_env()?;
    let mut motion_total = [0i64; 4];
    let mut scroll_total = [0i64; 2];
    let mut last_input_at = Instant::now();
    let mut typed = client_io::clipboard::TypedText::default();
    let live = output.live.is_some();
    // SDL audio must be opened on this (main) thread. The stream goes on without it.
    let mut microphone = (live && control.microphone)
        .then(client_io::microphone::Sender::open)
        .and_then(|opened| {
            opened
                .inspect(|_| eprintln!("MyGS microphone: sending to the host"))
                .inspect_err(|error| eprintln!("MyGS microphone unavailable: {error:#}"))
                .ok()
        });
    let frame_ready = std::sync::Arc::new(tokio::sync::Notify::new());
    let (feedback_tx, mut feedback_rx) = mpsc::channel::<client_io::TaggedFeedback>(32);
    // Controllers announced during play; the host may take seconds to build each device.
    let (seat_tx, mut seat_rx) =
        mpsc::unbounded_channel::<(Vec<myinput::ControllerArrival>, Result<Reply>)>();
    let (stop_media, stop_media_rx) = tokio::sync::watch::channel(false);
    let audio_stats = std::sync::Arc::new(AudioStats::default());
    let mut speaker_bus = controller_audio_bus(
        native_controller
            .as_ref()
            .and_then(controller_relay::native_client::NativeClient::audio_bus),
        pads.as_ref()
            .is_none_or(controller_relay::pads::Pads::raw_ready),
    );
    // SDL audio must be opened on this (main) thread. Bluetooth opens only a worker.
    let initial_speaker = if live {
        native_controller
            .as_mut()
            .and_then(|native| open_speaker(speaker_bus, native, &audio_stats))
            .map(std::sync::Arc::new)
    } else {
        None
    };
    let (speaker_tx, speaker_rx) = tokio::sync::watch::channel(initial_speaker);
    // The reader is scoped to this playback attachment and owns partial
    // frames through idle waits. Dropping it stops the host subscription.
    let mut event_task = tokio::task::JoinSet::new();
    let (capture_tx, capture_rx) = mpsc::channel(4);
    let mut capture_rx = control.session_events.then_some(capture_rx);
    let (resolution_tx, resolution_rx) = mpsc::channel(4);
    let mut resolution_rx = control.session_events.then_some(resolution_rx);
    let mut stream_events = control.session_events.then(|| {
        let (tx, rx) = mpsc::channel(1);
        event_task.spawn(read_stream_formats(
            connection.clone(),
            control.credential.clone(),
            tx,
            capture_tx,
            resolution_tx,
        ));
        rx
    });
    let (cursor_draw, cursor_draw_rx) = tokio::sync::watch::channel(false);
    let mut cursor_tasks = tokio::task::JoinSet::new();
    let mut remote_cursor = None;
    let mut cursor_rx = None;
    // One display interval; 60 Hz when SDL does not know the screen's rate.
    let cursor_interval = window
        .as_ref()
        .and_then(|window| window.surface_lease().ok()?.refresh_millihz())
        .map_or(Duration::from_micros(16_667), |millihz| {
            Duration::from_secs_f64(1000.0 / f64::from(millihz.max(1)))
        });
    if control.cursor_apart && window.is_some() {
        let (tx, rx) = mpsc::channel(8);
        cursor_tasks.spawn(client_io::cursor::run(
            connection.clone(),
            control.credential.clone(),
            cursor_draw_rx,
            tx,
        ));
        remote_cursor = Some(client_io::cursor::Display::default());
        cursor_rx = Some(rx);
    }
    // `capture-fallback-v1`: the decoded count when the host said it waits for the game's
    // first picture (the no-video timer holds until more decode).
    let mut capture_hold: Option<u64> = None;
    // After the controller returns: when to try its audio device, and tries left.
    let mut speaker_due = controller_relay::bt_audio::UsbSpeakerRetry::default();
    // A wired DualSense plugged in during play, opened off the tick (its guard may take 5 s).
    let (raw_open_tx, mut raw_open_rx) =
        mpsc::channel::<Result<(controller_relay::native_client::NativeClient, PathBuf)>>(1);
    let mut datagrams = control.datagrams;
    let media_progress = std::sync::Arc::new([0, 0].map(std::sync::atomic::AtomicU64::new));
    let mut watchdog =
        client_io::video_watchdog::VideoWatchdog::new(Instant::now(), control.audio_off);
    let decoder_failed =
        || client_io::video_watchdog::Ended(mss_transport::CloseReason::DecoderFailed);
    let mut decoder_reports = tokio::task::JoinSet::new();
    let mut lighter_asked = Vec::new();
    let mut first_frame = false;
    let mut remembered = client_io::decoder_memory::Stream::default();
    let mut summary = client_io::stream_stats::SessionSummary::default();
    let mut link = client_io::health::QualityHold::new(Instant::now());
    let mut overlay_text = String::new();
    let mut media_task: JoinHandle<Result<(SessionMedia, [u64; 2])>> =
        if let Some(player) = &output.live {
            let notify = frame_ready.clone();
            player.on_frame(move || notify.notify_one());
            let taken = std::mem::replace(&mut media, SessionMedia::new(epoch));
            spawn_live_media(
                connection.clone(),
                std::mem::take(&mut datagrams),
                std::mem::take(&mut rx),
                taken,
                player.input(),
                feedback_tx,
                stop_media_rx,
                speaker_rx,
                stream_events.take(),
                control.route_epoch.clone(),
                control.request_recovery,
                control.delivery_reports,
                stats_tx,
                media_progress.clone(),
            )
        } else {
            drop(feedback_tx);
            tokio::spawn(std::future::pending())
        };
    let matrix_hold = live && seconds.is_some() && stream_matrix();
    let mut matrix_started = false;
    let deadline = tokio::time::sleep(Duration::from_secs(if matrix_hold {
        120
    } else {
        seconds.unwrap_or(0)
    }));
    tokio::pin!(deadline);
    let interrupted = stopped(control.stop);
    tokio::pin!(interrupted);
    let mut state_updates_open = true;
    let mut notice_updates_open = true;
    let mut sequence = 0u64;
    let mut hid_sequence = 0u64;
    let mut control_sequence = 0u64;
    let mut keyframe_requested: Option<Instant> = None;
    let mut hid_tick = tokio::time::interval(Duration::from_millis(1));
    hid_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let background_pads = control.background_pads;
    let pad_combos = control.pad_combos != (0, 0) && window.is_some();
    let mut combos =
        client_io::pad_combos::PadCombos::new(control.pad_combos.0, control.pad_combos.1);
    let mut muted = false;
    let mut media_ended = false;
    let result:Result<()>=async {loop {tokio::select! {
        _=&mut interrupted=>break,
        _=&mut deadline,if seconds.is_some()=>{
            ensure!(!matrix_hold || matrix_started, "matrix playback startup timed out");
            if matrix_hold { eprintln!("MyGS matrix_finished"); }
            break;
        },
        changed=health.receiver.changed()=>{
            changed.context("host session health monitor stopped")?;
            match health.receiver.borrow().clone() {
                Some(client_io::health::SessionEnd::Clean(reason)) => {
                    // The desktop app words it from the id.
                    if let Some(reason) = reason { eprintln!("MyGS end reason: {}", client_io::video_watchdog::id(reason)); }
                    break
                },
                Some(client_io::health::SessionEnd::Quality(reason)) => return Err(reason.into()),
                Some(client_io::health::SessionEnd::Failed(failed)) => return Err(failed.into()),
                // Exits with the hand-over code, so the app shows it as one (no end reason).
                Some(client_io::health::SessionEnd::Moved) => return Err(ContinuedOn("another device".into()).into()),
                None => {},
            }
        },
        changed=health.notice_receiver.changed(),if notice_updates_open=>{
            if changed.is_err() {notice_updates_open=false;}
            if changed.is_ok() && let Some(notice)=health.notice_receiver.borrow().as_ref() { eprintln!("MyGS Steam service notice: {notice}"); }
        },
        changed=health.role_receiver.changed(),if role_updates_open=>{
            // Promoted: this screen's keyboard and mouse play now.
            if changed.is_err() { role_updates_open=false; }
            else if !lead && *health.role_receiver.borrow()==Some(ScreenRole::Lead) {
                lead=true;
                if let Some(cursor) = &mut remote_cursor
                    && let Err(error) = output.set_cursor(None, true).and_then(|()| cursor.promoted())
                {
                    eprintln!("MyGS cursor drawing stopped: {error:#}");
                    cursor_rx=None;
                    remote_cursor=None;
                    cursor_tasks.abort_all();
                }
                eprintln!("MyGS role: lead");
            }
        },
        changed=health.source_hdr_receiver.changed(),if source_hdr_updates_open=>{
            // An SDR game in an HDR stream is shown on an SDR swapchain; until the
            // first status the picture stays PQ. A failed change keeps the old output.
            if changed.is_err() { source_hdr_updates_open=false; }
            else if let Some(game_hdr)=*health.source_hdr_receiver.borrow()
                && let Err(error)=output.set_source_hdr(game_hdr)
            {
                eprintln!("MyGS picture output change failed: {error:#}");
            }
        },
        changed=health.state_receiver.changed(),if state_updates_open=>{
            if changed.is_err(){state_updates_open=false;}else{match *health.state_receiver.borrow(){MediaState::Starting=>{},MediaState::Streaming=>eprintln!("MyGS host is producing streaming media."),MediaState::Failed=>{}}}
        },
        _=frame_ready.notified(),if live=>{ if output.check()? { presentation_stats.presented(Instant::now()); } },
        feedback=feedback_rx.recv(),if live=>{
            if let Some(feedback)=feedback { apply_feedback(feedback,focused || background_pads,&mut pads,&mut physical)?; }
        },
        ended=&mut media_task,if live && !media_ended=>{
            // A finished JoinHandle panics when polled again, so teardown must skip it.
            media_ended=true;
            ended.context("live media receiver panicked")??;
            bail!("live media receiver ended");
        },
        Some(reply)=decoder_reports.join_next(),if !decoder_reports.is_empty()=>{
            // Refused or unanswered: no other codec is left, so the stream ends with the reason.
            if !matches!(reply, Ok(Ok(true))) { return Err(decoder_failed().into()); }
        },
        status=async {capture_rx.as_mut().unwrap().recv().await},if capture_rx.is_some()=>{
            use client_io::capture_fallback::Status;
            let decoded=output.live.as_ref().map_or(0,|p| p.decoded_video_frames());
            match status {
                Some(Status::Waiting)=>{ eprintln!("MyGS capture status: waiting"); capture_hold=Some(decoded); },
                None=>capture_rx=None,
            }
        },
        status=async {resolution_rx.as_mut().unwrap().recv().await},if resolution_rx.is_some()=>{
            match status {
                Some(status)=>eprintln!("MyGS resolution: {}", status.line()),
                None=>resolution_rx=None,
            }
        },
        remote=async {cursor_rx.as_mut().unwrap().recv().await},if cursor_rx.is_some()=>{
            if let Some(cursor) = &mut remote_cursor {
                let ended = remote.is_none();
                let event=remote.unwrap_or(client_io::cursor::Remote::InPicture);
                // Stored only (the tick presents it at most once per display interval) unless it ends.
                if let Err(error) = cursor.update(event, lead).and_then(|()| {
                    if !lead { output.set_cursor(cursor.frame(), ended)?; }
                    Ok(())
                }) {
                    eprintln!("MyGS cursor drawing stopped: {error:#}");
                    cursor_rx=None;
                    remote_cursor=None;
                    cursor_tasks.abort_all();
                    let _ = output.set_cursor(None, true);
                } else if ended {
                    cursor_rx=None;
                    remote_cursor=None;
                }
            }
        },
        Some(result)=event_task.join_next(),if !event_task.is_empty()=>{
            result.context("session event reader failed")?
                .context("session event subscription failed")?;
        },
        event=async {stream_events.as_mut().unwrap().recv().await},if stream_events.is_some()=>{
            if let Some(format)=event {
                if receive_stream_format(&mut media,&mut rx,format,control.route_epoch.as_ref())? {
                    if let Some(udp) = datagrams.udp() {
                        udp.reset_delivery_window();
                    }
                    if control.request_recovery {
                        keyframe_requested=request_recovery_keyframe(connection,&mut media,&mut control_sequence)?;
                    }
                }
            } else {
                stream_events=None;
            }
        },
        _=tick.tick()=>{
            let now=Instant::now();
            if let Some(sender)=&mut microphone && let Err(error)=sender.pump(connection,epoch_for_session(session)?) {
                eprintln!("MyGS microphone stopped: {error:#}");
                microphone=None;
            }
            if output.check()? {
                presentation_stats.presented(Instant::now());
            }
            if !lead
                && let Some(cursor) = &mut remote_cursor
                && cursor.take_redraw(now, cursor_interval)
                && let Err(error) = output.set_cursor(cursor.frame(), true)
            {
                eprintln!("MyGS cursor drawing stopped: {error:#}");
                cursor_rx=None;
                remote_cursor=None;
                cursor_tasks.abort_all();
                let _ = output.set_cursor(None, true);
            }
            if mss_player::take_probe_doubt() { client_io::decoder_memory::forget(); }
            if !first_frame && !presentation_stats.stalled(now) {
                first_frame = true;
                client_io::connect_stages::finished();
            }
            if let Some(player)=&mut output.live {
                if player.take_decoder_gave_up() {
                    if !control.live_format { return Err(decoder_failed().into()); }
                    eprintln!("MyGS video: asking the host for another codec");
                    decoder_reports.spawn(client_io::decoder_failure::report(connection.clone(),control.credential.clone()));
                }
                if let Some(codec)=player.take_decoder_too_slow() && control.live_format && !lighter_asked.contains(&codec) {
                    // Once per codec: a host that tries and fails stops the picture each time.
                    lighter_asked.push(codec);
                    // Video plays on meanwhile, and a refusal changes nothing.
                    tokio::spawn(client_io::decoder_failure::ask_lighter(connection.clone(),control.credential.clone(),codec,format.hdr));
                }
                let counts=media_progress.each_ref().map(|c| c.load(std::sync::atomic::Ordering::Relaxed));
                let decoded=player.decoded_video_frames();
                if client_io::capture_fallback::video_arrived(&mut capture_hold, decoded) { eprintln!("MyGS capture status: video arrived"); stats_dirty=true; }
                let starting=*health.state_receiver.borrow()==MediaState::Starting || capture_hold.is_some();
                let ended=watchdog.check(now,counts,decoded,starting);
                // Starting resets the watchdog, so it cannot tell then.
                remembered.decoding=first_frame && !starting && watchdog.decoding();
                if let Some(reason)=ended {
                    // No picture because the decoder is stopped: the host never sent the new codec.
                    let reason=if player.decoder_halted() {mss_transport::CloseReason::DecoderFailed} else {reason};
                    return Err(client_io::video_watchdog::Ended(reason).into());
                }
            }
            if !live {
                rx.expire(now);
                output.deliver(media.drain_timed(now)?)?;
            }
            let was_focused=focused;
            let mut saw_focus_loss=false;
            if let Some(window)=&mut window {
                if control.input_v2 && let Some(size)=stats_rx.borrow().1.map(|f| (f.width,f.height)) && picture_size!=Some(size) {
                    picture_size=Some(size);
                    window.allow_absolute(picture_size,format.aspect);
                }
                for event in window.poll()? {
                    match event {
                        mss_window::WindowEvent::Snapshot(snapshot)=>desktop=snapshot,
                        mss_window::WindowEvent::Quit=>return Ok(()),
                        mss_window::WindowEvent::ToggleStats=>toggle_stats(&mut stats_visible,&mut stats_dirty,&mut presentation_stats,now),
                        mss_window::WindowEvent::Paste if control.text_input=>{ if let Some(text)=window.clipboard_text() { typed.paste(&text); } },
                        mss_window::WindowEvent::Paste=>eprintln!("MyGS: this host cannot type pasted text"),
                        mss_window::WindowEvent::FocusLost=>saw_focus_loss=true,
                        mss_window::WindowEvent::Resize{pixel_width,pixel_height,..}=>{
                            if let Some(live)=&mut output.live && let Err(error)=live.resize(pixel_width,pixel_height) {
                                eprintln!("MyGS picture resize failed: {error:#}");
                            }
                        },
                        _=>{}
                    }
                }
                focused=window.is_focused();
                let drawing=!lead || (window.is_absolute() && window.is_captured());
                if let Some(cursor)=remote_cursor.as_mut() {
                    cursor.request_drawing(lead && drawing);
                    if *cursor_draw.borrow()!=drawing {
                        cursor_draw.send_replace(drawing);
                    }
                }
            }
            let mute = control.mute_unfocused && !focused;
            if mute != muted {
                muted = mute;
                if let Some(live)=&output.live { live.input().audio().set_muted(mute); }
            }
            input_latency.log_if_due(now, "client", "pad", 0);
            if stats_dirty || presentation_stats.due(now) {
                stats_dirty = false;
                let picture;
                if live {
                    let (net, stream_format) = *stats_rx.borrow();
                    network_stats = net;
                    picture = stream_format;
                } else {
                    picture = media.stream_format();
                }
                let (decode, dropped) = output.stats();
                summary.sample(decode, dropped);
                summary.net = network_stats;
                let notice = link.feed(client_io::health::quality(network_stats.loss_percent, network_stats.rtt_ms), now).notice().filter(|_| window.is_some());
                let udp_blocked = client_io::stream_stats::UDP_BLOCKED.load(std::sync::atomic::Ordering::Relaxed);
                let codec = picture.and_then(|v| v.codec).unwrap_or(format.video);
                let text = if stats_visible {
                    let picture = picture.map(|v| (v.width, v.height, v.fps))
                        .or(control.picture).unwrap_or_default();
                    let decoder = output.live.as_ref().and_then(|live| live.decoder_name());
                    let mut text = presentation_stats.text(now, picture, (codec, control.codec_reason.as_deref()), decoder.as_deref(), network_stats, decode, dropped);
                    input_latency.append_overlay(now, &mut text);
                    let text = if udp_blocked { format!("{}\n{text}", client_io::stream_stats::udp_notice(true)) } else { text };
                    match notice { Some(notice) => format!("{notice}\n{text}"), None => text }
                } else {
                    presentation_stats.reset_sample(now);
                    notice.unwrap_or_default().to_owned()
                };
                if stats_visible || text != overlay_text {
                    overlay_text.clone_from(&text);
                    if let Err(error) = output.set_stats_overlay(&text, presentation_stats.stalled(now)) {
                        stats_visible = false;
                        overlay_text.clear();
                        let _ = output.set_stats_overlay("", false);
                        eprintln!("MyGS stream stats overlay unavailable: {error:#}");
                    }
                }
            }
            // Background pads: the next state drops keyboard and mouse; the pads play on.
            if ((was_focused && !focused) || saw_focus_loss) && !background_pads {
                for rumble in physical.iter_mut().filter_map(|input|input.rumble.as_mut()) {rumble.stop()?;}
                if let Some(pads)=&mut pads {pads.stop_feedback();}
                if let Some(native)=&mut native_controller {write_raw_feedback_if_ready(pads.as_ref().is_none_or(controller_relay::pads::Pads::raw_ready), &native.neutral_output(), |report| native.feedback(report))?;}
                native_resume_after=now+Duration::from_millis(300);
                if lead {
                    send_input(connection,input_session,sequence,client_io::input_scope::released(last_input.as_ref()))?;
                    sequence=sequence.checked_add(1).context("input sequence exhausted")?;
                }
            }
            if (!(focused || background_pads) || now<native_resume_after) && neutral_renewed.elapsed()>=Duration::from_millis(100) {
                if let Some(native)=&mut native_controller {write_raw_feedback_if_ready(pads.as_ref().is_none_or(controller_relay::pads::Pads::raw_ready), &native.neutral_output(), |report| native.feedback(report))?;}
                neutral_renewed=now;
            }
            if lead && (native_controller.is_none()||!physical.is_empty()||window.is_some()) {
                let mut reads = PadReads::default();
                let states=client_io::surviving::read_surviving(&mut physical,|input| input.read(&mut reads),|input|input.physical.is_gamepad())?;
                let mut state=if focused {
                    client_io::input_scope::scoped_input(&states,&desktop,true,control.raw_input_proxy)?
                } else {
                    let state=client_io::input_scope::background_input(&states)?;
                    if background_pads { state } else { client_io::input_scope::released(Some(&state)) }
                };
                if let Some(test)=&mut input_selftest { test.apply(&mut state)?; }
                else if let Some(pads)=&mut pads {
                    let update=pads.poll()?;
                    for arrivals in update.arrived {
                        let (connection,seat_tx)=(connection.clone(),seat_tx.clone());
                        let ask=Request{version:1,credential:control.credential.clone(),action:Action::Controllers{arrivals:arrivals.clone()}};
                        tokio::spawn(async move { let _=seat_tx.send((arrivals,request(&connection,&ask).await)); });
                    }
                    if update.open_raw { let tx=raw_open_tx.clone(); tokio::spawn(async move { let _=tx.send(controller_relay::native_client::NativeClient::open_plugged_in(control_raw_families).await).await; }); }
                    state.controllers=update.snapshots;
                    reads=update.reads;
                    if !(focused || background_pads) { for c in &mut state.controllers { c.state=Default::default(); } }
                }
                if pad_combos {
                    match combos.observe(&state) {
                        Some(client_io::pad_combos::Combo::Leave)=>return Ok(()),
                        Some(client_io::pad_combos::Combo::Stats)=>toggle_stats(&mut stats_visible,&mut stats_dirty,&mut presentation_stats,now),
                        None=>{},
                    }
                }
                if control.swap_face_buttons {
                    let swap=myinput::mapping::swap_face;
                    state.controller.buttons=swap(state.controller.buttons);
                    for c in &mut state.controllers { c.state.buttons=swap(c.state.buttons); }
                }
                client_io::input_scope::mouse_options(&mut state,control.swap_mouse_buttons,control.reverse_scroll);
                if focused { state.text=typed.current_with(&state.keyboard_keys,now); }
                let moved=state.mouse_delta!=[0,0]||state.mouse_scroll!=[0,0];
                for (total,step) in motion_total.iter_mut().zip([state.mouse_delta[0],state.mouse_delta[1],state.mouse_scroll[0],state.mouse_scroll[1]]) { *total=total.wrapping_add(i64::from(step)); }
                state.motion_total=Some(motion_total);
                if control.input_v2 { client_io::input_scope::add_scroll_total(&mut state, &mut scroll_total); } else { client_io::input_scope::strip_input_v2(&mut state); }
                if legacy_input || moved || last_input.as_ref()!=Some(&state) || now.duration_since(last_input_at)>=Duration::from_millis(10) {
                    let reads = forwarded_pad_reads(&reads, focused || background_pads, input_selftest.is_some());
                    input_latency.send(reads, || send_input(connection,input_session,sequence,state.clone()))?;
                    sequence=sequence.checked_add(1).context("input sequence exhausted")?;
                    last_input=Some(state);
                    last_input_at=now;
                }
            }
        },
        seated=seat_rx.recv(),if pads.is_some()=>{
            match seated.context("controller replies ended")? {
                (arrivals,Ok(reply)) if reply.ok=>{ if let Some(pads)=&mut pads { pads.seated_in(&arrivals,&reply.emulators); } },
                (arrivals,Ok(reply))=>{ eprintln!("MyGS input: host refused a controller: {}",reply.message); if let Some(pads)=&mut pads { pads.not_seated(&arrivals); } },
                (arrivals,Err(error))=>{ eprintln!("MyGS input: controller not announced: {error:#}"); if let Some(pads)=&mut pads { pads.not_seated(&arrivals); } },
            }
        },
        opened=raw_open_rx.recv()=>{
            let Some(pads)=&mut pads else { continue };
            let opened=opened.context("controller open ended")?;
            if let Some(native)=controller_relay::native_client::NativeClient::adopt_plugged_in(opened,native_controller.is_none(),pads).await? {
                if control.feedback_lifetime.is_none() { let (lifetime,receive)=client_io::exit::NativeFeedbackDrain::start(connection.clone(),epoch); *control.feedback_lifetime=Some(lifetime); native_rx=receive; }
                native_controller=Some(native);
                speaker_due.start(Instant::now());
            }
        },
        _=hid_tick.tick(),if native_controller.is_some()=>{
            let reconnected = if let Some(native)=&mut native_controller { native.reconnect().await } else { false };
            // A pending alternate-form open holds a raw slot; success reclaims SDL before output.
            if let (Some(native),Some(pads))=(&native_controller,&mut pads) { pads.raw_link(native.connected(),native.reconnecting(),native.path()); }
            let raw_layout = native_controller.as_ref().map_or(myinput::raw_family::Layout::DualSense, controller_relay::native_client::NativeClient::layout);
            if let Some(native)=&mut native_controller&&let Some((report, at))=native.latest_timed_input()? && (focused || background_pads) && Instant::now()>=native_resume_after && pads.as_ref().is_none_or(controller_relay::pads::Pads::raw_ready) {
                if pad_combos {
                    match combos.observe_raw(&raw_layout.buttons_view(report)) {
                        Some(client_io::pad_combos::Combo::Leave)=>return Ok(()),
                        Some(client_io::pad_combos::Combo::Stats)=>toggle_stats(&mut stats_visible,&mut stats_dirty,&mut presentation_stats,Instant::now()),
                        None=>{},
                    }
                }
                let slot = pads.as_ref().and_then(controller_relay::pads::Pads::raw_slot);
                input_latency.send_raw(slot, at, || send_native_input(connection,epoch_for_session(session)?,hid_sequence,report))?;
                hid_sequence=hid_sequence.checked_add(1).context("native input sequence exhausted")?;
            }
            // latest_input also checks guard health. Remove a lost/fallback sink before any reopen.
            let bus = controller_audio_bus(
                native_controller.as_ref().and_then(controller_relay::native_client::NativeClient::audio_bus),
                pads.as_ref().is_none_or(controller_relay::pads::Pads::raw_ready),
            );
            if reconnected || bus != speaker_bus {
                speaker_bus = bus;
                speaker_tx.send_replace(None);
                speaker_due.stop();
                if live { match bus {
                    Some(myinput::rawhid::DualSenseBus::Usb) => speaker_due.start(Instant::now()),
                    // Bluetooth opens only a worker; no bus opens nothing.
                    bus => if let Some(speaker) = native_controller.as_mut().and_then(|native| open_speaker(bus, native, &audio_stats)) {
                        speaker_tx.send_replace(Some(std::sync::Arc::new(speaker)));
                    },
                }}
            }
            // USB SDL audio opens on this (main) thread after its device appears.
            if speaker_bus == Some(myinput::rawhid::DualSenseBus::Usb) && let Some(speaker) = speaker_due.poll(Instant::now(), mss_player::ControllerSpeaker::open) {
                speaker_tx.send_replace(Some(std::sync::Arc::new(ControllerAudioOutput::Usb(speaker))));
            }
        },
        report=native_rx.recv(),if native_controller.is_some()=>{
            let report=report.context("native feedback receiver ended")??;
            myinput::rawhid::validate_raw_output(&report)?;
            if (focused || background_pads) && Instant::now()>=native_resume_after {write_raw_feedback_if_ready(pads.as_ref().is_none_or(controller_relay::pads::Pads::raw_ready), &report, |report| native_controller.as_mut().unwrap().feedback(report))?;}
        },
        data=datagrams.read(connection,&mut rx),if !live=>{
            let (now, frame)=data?;
            if let Some(frame)=frame {
                if let Some(feedback)=datagrams.accept(&mut media,frame,now)? { apply_feedback(feedback,focused || background_pads,&mut pads,&mut physical)?; }
                output.deliver(media.drain_timed(now)?)?;
            }
        },
    }
        if matrix_hold && !matrix_started
            && output.live.as_ref().is_some_and(|player| player.rendered_video_frames() != 0)
        {
            matrix_started = true;
            deadline.as_mut().reset(tokio::time::Instant::now() + Duration::from_secs(seconds.unwrap()));
        }
        if !live {
            let media_epoch=media.epoch();
            if let Some(sample) = datagrams.sample(&mut media, connection, control.delivery_reports, &mut collector, Instant::now())? {
                network_stats = StreamNetworkStats {
                    capture_ms: rx.take_capture_time_ms(),
                    host_ms: rx.take_host_time_ms(),
                    ..sample
                };
            }
            if control.request_recovery && media_epoch != epoch && format.common_clock && media.needs_keyframe()
                && keyframe_requested.is_none_or(|at| at.elapsed() >= Duration::from_millis(100))
            {
                keyframe_requested=request_keyframe(connection,media_epoch,&mut control_sequence)?;
            }
        }
        // A host refusal or typed fallback must not retain a Bluetooth writer, even
        // between HID ticks. The next ready raw tick creates a fresh sink.
        if speaker_bus == Some(myinput::rawhid::DualSenseBus::Bluetooth)
            && (!native_controller.as_ref().is_some_and(controller_relay::native_client::NativeClient::connected)
                || !pads.as_ref().is_none_or(controller_relay::pads::Pads::raw_ready))
        {
            speaker_tx.send_replace(None);
            speaker_bus = None;
        }
    }Ok(())}.await;
    // Teardown below presents nothing; it must not count as a freeze.
    let ended = Instant::now();
    drop(event_task);
    // Latest-value replacement releases the current worker before guard teardown.
    speaker_tx.send_replace(None);
    if live && !media_ended {
        let _ = stop_media.send(true);
        match tokio::time::timeout(Duration::from_secs(2), &mut media_task).await {
            Ok(Ok(Ok((returned, counts)))) => {
                media = returned;
                output.counts = counts;
            }
            Ok(Ok(Err(error))) => eprintln!("MyGS live media receiver: {error:#}"),
            Ok(Err(error)) => eprintln!("MyGS live media receiver failed: {error}"),
            Err(_) => {
                media_task.abort();
                let _ = (&mut media_task).await;
            }
        }
    } else {
        media_task.abort();
    }
    audio_stats.finish().await;
    // Switch the retained reader to drain-only before any potentially slow local teardown.
    drop(native_rx);
    // Best-effort immediate release; host's independent 250ms lease is authoritative.
    if let Some(native) = &native_controller {
        let _ = send_native_input(
            connection,
            epoch_for_session(session)?,
            hid_sequence,
            &native.neutral_input(),
        );
    }
    let native_cleanup = if let Some(native) = &mut native_controller {
        native.stop().await
    } else {
        Ok(())
    };
    drop(native_controller);
    if lead {
        let _ = send_input(connection, input_session, sequence, InputState::default());
    }
    for rumble in physical
        .iter_mut()
        .filter_map(|input| input.rumble.as_mut())
    {
        let _ = rumble.stop();
    }
    if let Some(pads) = &mut pads {
        pads.stop_feedback();
    }
    health.stop().await;
    let freezes = presentation_stats.gaps(ended).0;
    if live {
        summary.net = stats_rx.borrow().0;
    }
    let udp_blocked =
        client_io::stream_stats::UDP_BLOCKED.load(std::sync::atomic::Ordering::Relaxed);
    eprintln!(
        "MyGS stream summary: {}",
        summary.text(freezes, udp_blocked)
    );
    let delivered = output.close(freezes).await;
    // The caller retains the feedback reader through Close/Disconnect acknowledgement.
    // Physical output is already neutralized; subsequent reports are only drained.
    let stats = connection.stats().path;
    eprintln!(
        "MyGS network-only diagnostics: rtt_ms={:.3} lost_packets={} cwnd_bytes={} fec_recovered_units={} (RTT excludes capture/encode/decode/display; loss counts this client's sent packets)",
        stats.rtt.as_secs_f64() * 1000.,
        stats.lost_packets,
        stats.cwnd,
        media.recovered_frames()
    );
    result?;
    native_cleanup?;
    let delivered = delivered?;
    println!(
        "Received {} video bytes and {} audio bytes",
        delivered[0], delivered[1]
    );
    Ok(())
}

#[cfg(test)]
mod timing_record_tests {
    use super::*;
    #[tokio::test]
    async fn recorder_keeps_common_source_origin_in_byte_offset_sidecars() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let directory = temp.path().join("recording").display().to_string();
        let format = PlaybackFormat {
            hdr: false,
            video: mss_media::VideoCodec::H264,
            audio: mss_audio::AudioCodec::RawPcm,
            audio_layout: Default::default(),
            audio_frame_ms: 5,
            common_clock: true,
            window_mode: PlaybackWindowMode::Headless,
            aspect: AspectMode::Fit,
            audio_delay_samples: 0,
            latency: mss_player::LatencyProfile::Low,
        };
        let mut output = PlaybackOutput::start(&format, Some(&directory), None).await?;
        output.deliver([
            vec![DecodedBuffer {
                pts_ns: Some(1_025_000_000),
                payload: vec![0, 0, 0, 1, 0x67],
            }],
            vec![DecodedBuffer {
                pts_ns: Some(1_000_000_000),
                payload: vec![0; 960],
            }],
        ])?;
        assert_eq!(output.close(0).await?, [5, 960]);
        let read = |name: &str| -> Result<serde_json::Value> {
            Ok(serde_json::from_str(&std::fs::read_to_string(
                PathBuf::from(&directory).join(name),
            )?)?)
        };
        let video = read("video-timing.jsonl")?;
        let audio = read("audio-timing.jsonl")?;
        let metadata = read("stream.json")?;
        assert_eq!(video["pts_ns"], 1_025_000_000u64);
        assert_eq!(audio["pts_ns"], 1_000_000_000u64);
        assert_eq!(video["offset"], 0);
        assert_eq!(video["length"], 5);
        assert_eq!(metadata["capture_clock"], "common");
        assert_eq!(metadata["video_payload_format"], "annex_b");
        Ok(())
    }
}

#[cfg(test)]
mod headless_output_tests {
    use super::*;
    #[tokio::test]
    async fn live_format_linux_reports_invalid_event() -> Result<()> {
        let event =
            serde_json::json!({"type":"stream.format","epoch":4,"width":2560,"height":1440});
        let result = fixture_play(Some(event), Fixture::default()).await?;
        let error = result.expect_err("invalid session event must end Linux playback");
        assert!(format!("{error:#}").contains("invalid session event"));
        Ok(())
    }

    #[tokio::test]
    async fn live_format_linux_clean_finish_allows_clean_playback_exit() -> Result<()> {
        fixture_play(None, Fixture::default()).await??;
        Ok(())
    }

    #[tokio::test]
    async fn a_viewer_health_check_uses_the_screen_session_id() -> Result<()> {
        // A viewer after a live format change: its media epoch (7) is not the screen's (3).
        let viewer = client_io::watch::session(SESSION.into(), Some(7))?;
        let fixture = Fixture {
            session: Some(&viewer),
            ..Fixture::default()
        };
        fixture_play(None, fixture).await??;
        Ok(())
    }

    #[tokio::test]
    async fn a_stop_asked_before_the_loop_ends_playback() -> Result<()> {
        // The host keeps the game running: only the stop asked during setup ends playback.
        let fixture = Fixture {
            hold: true,
            stopped: true,
            ..Fixture::default()
        };
        fixture_play(None, fixture).await??;
        Ok(())
    }

    const SESSION: &str = "0000000000000003000000000000000000000000000000000000000000000000";

    #[derive(Default)]
    struct Fixture<'a> {
        /// The session play() uses for media; `SESSION` when none.
        session: Option<&'a str>,
        /// The host never ends the game.
        hold: bool,
        /// SIGINT or SIGTERM came before play() started.
        stopped: bool,
    }

    async fn fixture_play(
        event: Option<serde_json::Value>,
        fixture: Fixture<'_>,
    ) -> Result<Result<()>> {
        let hold = fixture.hold;
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = mss_transport::bind_server("127.0.0.1:0".parse()?, &identity)?;
        let (client, peer) = tokio::join!(
            mss_transport::connect(server.local_addr()?, identity.certificate_der()),
            async { server.accept().await.unwrap().await }
        );
        let (_endpoint, connection) = client?;
        let peer = peer?;
        let mut serving = tokio::task::JoinSet::new();
        serving.spawn(async move {
            let reply = serde_json::json!({"ok":true,"message":"ok","games":[],
                "running":"fixture","session_id":SESSION});
            let ended = serde_json::json!({"ok":true,"message":"ok","games":[]});
            let mut subscription_finished = false;
            let mut running = true;
            let mut held = Vec::new();
            while let Ok((mut send, mut recv)) = peer.accept_bi().await {
                let request: Request = read_json(&mut recv).await?;
                match request.action {
                    Action::Status => {
                        write_json(&mut send, if running { &reply } else { &ended }).await?;
                        // Give the receiver a health interval to process the finish.
                        running = !subscription_finished;
                    }
                    Action::SessionEvents {} => {
                        write_json(&mut send, &reply).await?;
                        if let Some(event) = &event {
                            mss_transport::write_event_json(&mut send, event).await?;
                        } else if hold {
                            held.push(send);
                            continue;
                        } else {
                            subscription_finished = true;
                        }
                    }
                    _ => bail!("unexpected fixture request"),
                }
                send.finish()?;
            }
            Ok::<_, anyhow::Error>(())
        });

        let recording = tempfile::tempdir()?;
        let path = recording.path().to_string_lossy().into_owned();
        let credential = StreamGrant {
            device: "fixture".into(),
            token: "0".repeat(64),
        };
        Ok(tokio::time::timeout(
            Duration::from_secs(5),
            play(
                &connection,
                PlaybackControl {
                    datagrams: MediaDatagrams::default(),
                    late_window: Duration::from_millis(80),
                    early_loss: true,
                    delivery_reports: false,
                    stats_overlay: false,
                    picture: None,
                    codec_reason: None,
                    request_recovery: true,
                    ref_invalidation: false,
                    session: fixture.session.unwrap_or(SESSION),
                    status_session: SESSION,
                    credential: &credential,
                    native: None,
                    pads: None,
                    raw_input_proxy: false,
                    swap_face_buttons: false,
                    swap_mouse_buttons: false,
                    reverse_scroll: false,
                    pad_combos: (0, 0),
                    background_pads: false,
                    mute_unfocused: false,
                    text_input: false,
                    microphone: false,
                    feedback_lifetime: &mut None,
                    session_events: true,
                    cursor_apart: false,
                    live_format: false,
                    audio_off: false,
                    route_epoch: None,
                    input_v2: false,
                    raw_families: true,
                    watch_only: false,
                    stop: tokio::sync::watch::channel(fixture.stopped).1,
                },
                PlaybackFormat {
                    hdr: false,
                    video: mss_media::VideoCodec::H264,
                    audio: mss_audio::AudioCodec::RawPcm,
                    audio_layout: Default::default(),
                    audio_frame_ms: 5,
                    common_clock: true,
                    window_mode: PlaybackWindowMode::Headless,
                    aspect: AspectMode::Fit,
                    audio_delay_samples: 0,
                    latency: mss_player::LatencyProfile::Low,
                },
                Some(&path),
                &[],
                None,
            ),
        )
        .await?)
    }

    #[tokio::test]
    #[ignore = "subprocess fixture uses only a private fake ffplay executable"]
    async fn legacy_headless_child() -> Result<()> {
        if std::env::var_os("MYGS_HEADLESS_DECODER_MARKER").is_none() {
            return Ok(());
        }
        let format = PlaybackFormat {
            hdr: false,
            video: mss_media::VideoCodec::H264,
            audio: mss_audio::AudioCodec::RawPcm,
            audio_layout: Default::default(),
            audio_frame_ms: 5,
            common_clock: false,
            window_mode: PlaybackWindowMode::Headless,
            aspect: AspectMode::Fit,
            audio_delay_samples: 0,
            latency: mss_player::LatencyProfile::Low,
        };
        let error = PlaybackOutput::start(&format, None, None)
            .await
            .err()
            .context("legacy headless unexpectedly started decoders")?;
        ensure!(
            error
                .to_string()
                .contains("headless legacy playback is unsupported"),
            "unexpected rejection: {error}"
        );
        Ok(())
    }
    #[tokio::test]
    async fn legacy_headless_rejects_before_any_decoder_spawn() -> Result<()> {
        let calls = with_fake_ffplay("legacy_headless_child").await?;
        ensure!(calls.is_empty(), "legacy headless spawned a decoder");
        Ok(())
    }
    /// Runs an ignored test of this module in a child process whose only `ffplay` is a script
    /// that notes its start, then its first input line with its arguments. Returns the notes.
    async fn with_fake_ffplay(test: &str) -> Result<String> {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir()?;
        let marker = directory.path().join("decoder-called");
        let fake = directory.path().join("ffplay");
        std::fs::write(
            &fake,
            br#"#!/bin/sh
echo called >> "$MYGS_HEADLESS_DECODER_MARKER"
read -r line
echo "$line $*" >> "$MYGS_HEADLESS_DECODER_MARKER"
"#,
        )?;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700))?;
        let child = tokio::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                &format!("headless_output_tests::{test}"),
                "--ignored",
                "--nocapture",
            ])
            .env("PATH", directory.path())
            .env("MYGS_HEADLESS_DECODER_MARKER", &marker)
            .env("SDL_AUDIO_DRIVER", "dummy")
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(Duration::from_secs(15), child).await??;
        ensure!(
            output.status.success(),
            "child regression failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(std::fs::read_to_string(&marker).unwrap_or_default())
    }
    #[tokio::test]
    #[ignore = "subprocess fixture uses only a private fake ffplay executable"]
    async fn legacy_format_child() -> Result<()> {
        let Some(marker) = std::env::var_os("MYGS_HEADLESS_DECODER_MARKER") else {
            return Ok(());
        };
        let calls = || std::fs::read_to_string(&marker).unwrap_or_default();
        let mut format = PlaybackFormat {
            hdr: false,
            video: mss_media::VideoCodec::H264,
            audio: mss_audio::AudioCodec::RawPcm,
            audio_layout: Default::default(),
            audio_frame_ms: 5,
            common_clock: true,
            window_mode: PlaybackWindowMode::Windowed,
            aspect: AspectMode::Fit,
            audio_delay_samples: 0,
            latency: mss_player::LatencyProfile::Low,
        };
        let mut current = PlaybackOutput::start(&format, None, None).await?;
        ensure!(
            current.live.is_some() && current.writers.is_none() && current.processes.is_empty(),
            "the current format plays in the live player only"
        );
        current.close(0).await?;

        format.common_clock = false;
        for aspect in [AspectMode::Fill, AspectMode::Stretch] {
            format.aspect = aspect;
            let error = PlaybackOutput::start(&format, None, None)
                .await
                .err()
                .context("the old format accepted Fill or Stretch")?;
            ensure!(
                error.to_string().contains("require Common playback"),
                "unexpected rejection: {error}"
            );
        }

        format.aspect = AspectMode::Fit;
        let mut old = PlaybackOutput::start(&format, None, None).await?;
        ensure!(
            old.live.is_none() && old.writers.is_some() && old.processes.len() == 2,
            "the old format plays through two ffplay processes"
        );
        old.deliver(["video\n", "audio\n"].map(|line| {
            vec![DecodedBuffer {
                pts_ns: None,
                payload: line.into(),
            }]
        }))?;
        // Closing stops the processes, so wait for both notes of both first.
        let deadline = Instant::now() + Duration::from_secs(5);
        while calls().lines().count() < 4 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(old.close(0).await?, [6, 6]);
        Ok(())
    }
    /// A standalone host without the bundled compositor and old hosts send the old format.
    #[tokio::test]
    async fn the_old_format_plays_through_ffplay_and_the_current_one_does_not() -> Result<()> {
        let calls = with_fake_ffplay("legacy_format_child").await?;
        let mut calls: Vec<_> = calls.lines().collect();
        calls.sort_unstable();
        ensure!(
            matches!(calls[..], [audio, "called", "called", video]
                if audio.starts_with("audio ") && audio.contains("s16le")
                    && video.starts_with("video ") && video.contains("low_delay")),
            "ffplay got {calls:?}"
        );
        Ok(())
    }
    #[tokio::test]
    async fn legacy_recording_remains_sink_free_when_headless_flag_is_present() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("recording").display().to_string();
        let format = PlaybackFormat {
            hdr: false,
            video: mss_media::VideoCodec::H264,
            audio: mss_audio::AudioCodec::RawPcm,
            audio_layout: Default::default(),
            audio_frame_ms: 5,
            common_clock: false,
            window_mode: PlaybackWindowMode::Headless,
            aspect: AspectMode::Fit,
            audio_delay_samples: 0,
            latency: mss_player::LatencyProfile::Low,
        };
        let mut output = PlaybackOutput::start(&format, Some(&path), None).await?;
        ensure!(
            output.live.is_none() && output.processes.is_empty(),
            "recording started playback sinks"
        );
        assert_eq!(output.close(0).await?, [0, 0]);
        Ok(())
    }
}

#[cfg(test)]
mod receiver_quality_tests {
    use super::*;

    /// A launch of "fixture" with every option off.
    fn fixture_launch() -> Action {
        serde_json::from_value(serde_json::json!({"type": "launch", "game": "fixture"})).unwrap()
    }
    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }
    #[test]
    fn a_local_stream_drops_network_protection_and_keeps_the_rest() {
        // What the desktop sends for Continue here (`processes::fixed_options`).
        let desktop = args(&[
            "--fec-scheme",
            "auto",
            "--audio-fec",
            "on",
            "--pacing",
            "on",
            "--late-window",
            "80",
            "--zero-copy",
            "off",
            "--loss-recovery",
            "request",
            "--vsync",
            "auto",
            "--video-transport",
            "udp",
            "--bitrate",
            "50000",
        ]);
        for unpaced in [true, false] {
            let mut quality = ReceiverQuality::parse(&desktop).unwrap();
            let line = quality.local_stream(unpaced);
            assert!(
                line.starts_with("MyGS local stream: fec=off audio_fec=off"),
                "{line}"
            );
            assert!(line.contains(if unpaced {
                "pacing=off"
            } else {
                "pacing=on reason=rmem_max"
            }));
            let mut caps = ClientCapabilities::default();
            quality.apply(&mut caps);
            assert_eq!(
                (caps.fec, caps.fec_adaptive, caps.fec_rs),
                (Some(false), None, None)
            );
            assert_eq!(caps.audio_fec, Some(false));
            assert_eq!(caps.pacing, Some(!unpaced));
            assert_eq!(quality.late_window_ms, Some(20));
            assert_eq!(quality.zero_copy.as_deref(), Some("auto"));
            // Recovery, vsync, transport and bitrate stay the device's choice.
            assert!(quality.request_recovery());
            assert_eq!(quality.vsync.as_deref(), Some("auto"));
            assert_eq!(caps.video_transport, Some(VideoTransport::Udp));
            assert_eq!(caps.bitrate_kbps, Some(50000));
        }
        // A remote stream keeps every setting as parsed.
        let mut caps = ClientCapabilities::default();
        ReceiverQuality::parse(&desktop).unwrap().apply(&mut caps);
        assert_eq!(
            (caps.fec, caps.fec_rs, caps.audio_fec, caps.pacing),
            (Some(true), Some(true), Some(true), Some(true))
        );
    }
    #[test]
    fn explicit_fps_is_valid_for_complete_launch_config() {
        for fps in [30, 240] {
            let quality = ReceiverQuality::parse(&args(&["--fps", &fps.to_string()])).unwrap();
            let mut caps = ClientCapabilities::default();
            quality.apply(&mut caps);
            let mut launch = fixture_launch();
            apply_launch_target(&mut launch, &caps, None).unwrap();
            if let Action::Launch {
                stream_target: Some(target),
                ..
            } = launch
            {
                assert_eq!(
                    target
                        .session_config(&HostConfig::default())
                        .unwrap()
                        .video
                        .fps,
                    fps
                );
            } else {
                panic!("explicit FPS omitted launch target");
            }
        }
        for fps in [0, 1, 29, 241, 360] {
            assert!(
                ReceiverQuality::parse(&args(&["--fps", &fps.to_string()])).is_err(),
                "accepted {fps} FPS"
            );
        }
    }
    #[test]
    fn fps_millis_sets_the_rounded_rate_and_the_fraction() {
        let mut caps = ClientCapabilities::default();
        ReceiverQuality::parse(&args(&["--fps-millis", "59940"]))
            .unwrap()
            .apply(&mut caps);
        assert_eq!((caps.max_fps, caps.fps_millis), (60, Some(59_940)));
        assert!(caps.target_resolution);
        ReceiverQuality::parse(&args(&["--fps", "120", "--fps-millis", "119880"])).unwrap();
        assert!(ReceiverQuality::parse(&args(&["--fps", "60", "--fps-millis", "119880"])).is_err());
        assert!(ReceiverQuality::parse(&args(&["--fps-millis", "29970"])).is_err());
        let mut caps = ClientCapabilities::default();
        ReceiverQuality::parse(&args(&["--fps", "60"]))
            .unwrap()
            .apply(&mut caps);
        assert_eq!(caps.fps_millis, None);
    }
    #[test]
    fn receiver_caps_preserve_defaults_and_apply_explicit_limits() {
        let defaults = ClientCapabilities::default();
        let mut caps = ClientCapabilities::default();
        ReceiverQuality::parse(&[]).unwrap().apply(&mut caps);
        assert_eq!(
            (caps.max_width, caps.max_height, caps.max_fps),
            (defaults.max_width, defaults.max_height, defaults.max_fps)
        );
        ReceiverQuality::parse(&args(&[
            "--width", "1280", "--height", "720", "--fps", "30",
        ]))
        .unwrap()
        .apply(&mut caps);
        assert_eq!(
            (caps.max_width, caps.max_height, caps.max_fps),
            (1280, 720, 30)
        );
        assert_eq!(caps.codecs, defaults.codecs);
        assert!(caps.target_resolution);
    }
    #[test]
    fn selected_dimensions_reach_launch_wire_before_stream_and_match_negotiation() {
        {
            let mut caps = ClientCapabilities::default();
            ReceiverQuality::parse(&args(&[
                "--width", "2561", "--height", "1440", "--fps", "120",
            ]))
            .unwrap()
            .apply(&mut caps);
            let mut launch = fixture_launch();
            apply_launch_target(&mut launch, &caps, None).unwrap();
            let wire = serde_json::to_value(&launch).unwrap();
            assert_eq!(
                wire["stream_target"],
                serde_json::json!({"hide_cursor":true,"width":2560,"height":1440,"fps":120})
            );
            let video = negotiate_video(&HostConfig::default().video, &caps).unwrap();
            assert_eq!((video.width, video.height, video.fps), (2560, 1440, 120));
        }
        let mut launch = fixture_launch();
        apply_launch_target(&mut launch, &ClientCapabilities::default(), None).unwrap();
        assert!(
            serde_json::to_value(launch)
                .unwrap()
                .get("stream_target")
                .is_none()
        );
    }
    #[test]
    fn every_window_setting_value_reaches_the_window_and_defaults_change_nothing() {
        use mygs_library::settings_registry::find;
        for (key, flag) in [
            ("streaming.monitor", "--monitor"),
            ("streaming.capture_system_keys", "--system-keys"),
            ("streaming.quit_shortcut", "--quit-shortcut"),
            ("streaming.release_shortcut", "--release-shortcut"),
        ] {
            let definition = find(key).unwrap();
            for choice in &definition.values {
                let value = choice.value.as_str().unwrap();
                assert!(
                    mss_window::WindowOptions::parse(&args(&[flag, value])).is_ok(),
                    "{key} {value}"
                );
            }
            let default = definition.default.as_str().unwrap();
            let parsed = mss_window::WindowOptions::parse(&args(&[flag, default])).unwrap();
            let today = mss_window::WindowOptions::default();
            assert_eq!(
                (
                    parsed.monitor,
                    parsed.system_keys,
                    parsed.input.quit,
                    parsed.input.release_capture
                ),
                (
                    today.monitor,
                    today.system_keys,
                    today.input.quit,
                    today.input.release_capture
                ),
                "{key}"
            );
        }
    }
    #[test]
    fn vsync_and_adaptive_sync_flags_are_optional_and_validated() {
        let none = ReceiverQuality::parse(&[]).unwrap();
        assert!(none.vsync.is_none() && none.adaptive_sync.is_none());
        let parsed =
            ReceiverQuality::parse(&args(&["--vsync", "off", "--adaptive-sync", "on"])).unwrap();
        assert_eq!(
            (parsed.vsync.as_deref(), parsed.adaptive_sync),
            (Some("off"), Some(true))
        );
        for values in [vec!["--vsync", "adaptive"], vec!["--adaptive-sync", "yes"]] {
            assert!(
                ReceiverQuality::parse(&args(&values)).is_err(),
                "{values:?}"
            );
        }
    }
    #[test]
    fn zero_copy_flag_is_optional_and_validated() {
        assert!(ReceiverQuality::parse(&[]).unwrap().zero_copy.is_none());
        for value in ["off", "auto"] {
            let parsed = ReceiverQuality::parse(&args(&["--zero-copy", value])).unwrap();
            assert_eq!(parsed.zero_copy.as_deref(), Some(value));
        }
        for values in [vec!["--zero-copy"], vec!["--zero-copy", "on"]] {
            assert!(
                ReceiverQuality::parse(&args(&values)).is_err(),
                "{values:?}"
            );
        }
    }
    #[test]
    fn decoder_flag_is_optional_and_validated() {
        assert!(ReceiverQuality::parse(&[]).unwrap().decoder.is_none());
        for value in ["auto", "software", "hardware"] {
            let parsed = ReceiverQuality::parse(&args(&["--decoder", value])).unwrap();
            assert_eq!(parsed.decoder.as_deref(), Some(value));
        }
        for values in [
            vec!["--decoder"],
            vec!["--decoder", "vaapi"],
            vec!["--decoder", "auto", "--decoder", "software"],
        ] {
            assert!(
                ReceiverQuality::parse(&args(&values)).is_err(),
                "{values:?}"
            );
        }
    }

    #[test]
    fn swap_face_buttons_is_an_optional_on_off_flag() {
        let parse = |a: &[&str]| ReceiverQuality::parse(&args(a));
        assert_eq!(parse(&[]).unwrap().swap_face_buttons, None);
        assert_eq!(
            parse(&["--swap-face-buttons", "on"])
                .unwrap()
                .swap_face_buttons,
            Some(true)
        );
        assert!(parse(&["--swap-face-buttons", "yes"]).is_err());
    }

    #[test]
    fn mouse_options_are_optional_on_off_flags() {
        let parse = |a: &[&str]| ReceiverQuality::parse(&args(a));
        assert_eq!(parse(&[]).unwrap().reverse_scroll, None);
        let q = parse(&["--reverse-scroll", "on", "--swap-mouse-buttons", "off"]).unwrap();
        assert_eq!(
            (q.reverse_scroll, q.swap_mouse_buttons),
            (Some(true), Some(false))
        );
    }

    #[test]
    fn pad_combos_background_pads_and_mute_are_optional_on_off_flags() {
        let parse = |a: &[&str]| ReceiverQuality::parse(&args(a));
        let none = parse(&[]).unwrap();
        assert_eq!(
            (none.pad_combos, none.background_pads, none.mute_unfocused),
            (None, None, None)
        );
        let set = parse(&[
            "--pad-combos",
            "off",
            "--background-pads",
            "on",
            "--mute-unfocused",
            "on",
        ])
        .unwrap();
        assert_eq!(
            (set.pad_combos, set.background_pads, set.mute_unfocused),
            (Some(false), Some(true), Some(true))
        );
        assert!(parse(&["--mute-unfocused", "yes"]).is_err());
        assert_eq!(none.microphone, None);
        assert_eq!(
            parse(&["--follow-game", "on"]).unwrap().follow_game,
            Some(true)
        );
        assert_eq!(
            parse(&["--microphone", "on"]).unwrap().microphone,
            Some(true)
        );
        assert!(parse(&["--pad-combos", "on", "--pad-combos", "on"]).is_err());
        assert_eq!((none.pad_leave, none.pad_stats), (None, None));
        let chords = parse(&["--pad-leave", "off", "--pad-stats", "select+lb+rb+y"]).unwrap();
        assert_eq!(
            (chords.pad_leave.as_deref(), chords.pad_stats.as_deref()),
            (Some("off"), Some("select+lb+rb+y"))
        );
        assert!(parse(&["--pad-leave", "a+b"]).is_err());
    }

    #[test]
    fn surround_is_asked_only_of_a_capable_host_and_a_surround_output() {
        let host = vec![mygs_host::AUDIO_LAYOUT_CAPABILITY.to_string()];
        let ask = |flag: &[&str], server: &[String], device: Option<u8>| {
            ReceiverQuality::parse(&args(flag))
                .unwrap()
                .surround(server, || device)
        };
        // Stereo and no flag never probe the device or ask.
        assert_eq!(ask(&[], &host, Some(8)), None);
        assert_eq!(ask(&["--audio-channels", "stereo"], &host, Some(8)), None);
        assert_eq!(ask(&["--audio-channels", "5.1"], &host, Some(6)), Some(6));
        assert_eq!(ask(&["--audio-channels", "5.1"], &host, Some(8)), Some(6));
        assert_eq!(ask(&["--audio-channels", "7.1"], &host, Some(8)), Some(8));
        // The output decides: 7.1 on 5.1 speakers is 5.1, on stereo or no device is stereo.
        assert_eq!(ask(&["--audio-channels", "7.1"], &host, Some(6)), Some(6));
        assert_eq!(ask(&["--audio-channels", "7.1"], &host, Some(2)), None);
        assert_eq!(ask(&["--audio-channels", "7.1"], &host, None), None);
        // An older host is never sent the field.
        assert_eq!(ask(&["--audio-channels", "7.1"], &[], Some(8)), None);
        assert!(ReceiverQuality::parse(&args(&["--audio-channels", "4.0"])).is_err());
    }
    #[test]
    fn host_output_flags_are_optional_explicit_and_validated() {
        assert!(ReceiverQuality::parse(&[]).unwrap().host_output.is_none());
        let selected = ReceiverQuality::parse(&args(&["--show-host", "on", "--host-audio", "off"]))
            .unwrap()
            .host_output
            .unwrap();
        assert!(selected.show_local);
        assert!(!selected.local_audio);
        let selected = ReceiverQuality::parse(&args(&["--host-audio", "on"]))
            .unwrap()
            .host_output
            .unwrap();
        assert!(!selected.show_local);
        assert!(selected.local_audio);
        for values in [
            vec!["--show-host"],
            vec!["--host-audio"],
            vec!["--show-host", "true"],
            vec!["--host-audio", "yes"],
            vec!["--show-host", "on", "--show-host", "off"],
            vec!["--host-audio", "off", "--host-audio", "on"],
        ] {
            assert!(
                ReceiverQuality::parse(&args(&values)).is_err(),
                "{values:?}"
            );
        }
    }
    #[test]
    fn selected_aspect_reaches_launch_wire_and_invalid_flags_fail() {
        for (value, expected) in [
            ("fit", AspectMode::Fit),
            ("fill", AspectMode::Fill),
            ("stretch", AspectMode::Stretch),
        ] {
            let quality = ReceiverQuality::parse(&args(&[
                "--aspect", value, "--width", "1920", "--height", "1080", "--fps", "60",
            ]))
            .unwrap();
            assert_eq!(quality.aspect, Some(expected));
            let aspect = quality.aspect;
            let mut caps = ClientCapabilities::default();
            quality.apply(&mut caps);
            let mut launch = fixture_launch();
            apply_launch_target(&mut launch, &caps, aspect).unwrap();
            assert_eq!(
                serde_json::to_value(launch).unwrap()["stream_target"]["aspect"],
                value
            );
        }
        for values in [
            vec!["--aspect"],
            vec!["--aspect", "zoom"],
            vec!["--aspect", "Fit"],
            vec!["--aspect", "fit", "--aspect", "fill"],
        ] {
            assert!(
                ReceiverQuality::parse(&args(&values)).is_err(),
                "{values:?}"
            );
        }
    }
    #[test]
    fn stream_choices_fill_capabilities_and_reject_bad_values() {
        let mut caps = ClientCapabilities::default();
        ReceiverQuality::parse(&args(&[
            "--bitrate",
            "50000",
            "--audio-codec",
            "pcm",
            "--fec",
            "on",
        ]))
        .unwrap()
        .apply(&mut caps);
        assert_eq!(
            (caps.bitrate_kbps, caps.audio_codec, caps.fec),
            (Some(50000), Some(mss_audio::AudioCodec::RawPcm), Some(true))
        );
        assert!(!caps.adaptive_bitrate);
        assert!(
            serde_json::to_value(&caps)
                .unwrap()
                .get("adaptive_bitrate")
                .is_none()
        );
        // Reed-Solomon is asked for with FEC on, and one switch goes back to XOR.
        assert_eq!(caps.fec_rs, Some(true));
        for (choice, wanted) in [
            (vec!["--fec-scheme", "xor"], None),
            (vec!["--fec-scheme", "auto"], Some(true)),
            (vec!["--fec", "off"], None),
        ] {
            ReceiverQuality::parse(&args(&choice))
                .unwrap()
                .apply(&mut caps);
            assert_eq!(caps.fec_rs, wanted, "{choice:?}");
        }
        // Audio parity stays on with video FEC off unless its own switch says off.
        assert_eq!(caps.audio_fec, Some(true));
        ReceiverQuality::parse(&args(&["--audio-fec", "off"]))
            .unwrap()
            .apply(&mut caps);
        assert_eq!(caps.audio_fec, Some(false));
        ReceiverQuality::default().apply(&mut caps);
        assert!(caps.adaptive_bitrate);
        assert_eq!(caps.bitrate_kbps, None);
        for values in [
            vec!["--bitrate", "999"],
            vec!["--bitrate", "x"],
            vec!["--audio-codec", "flac"],
            vec!["--fec", "maybe"],
            vec!["--fec"],
            vec!["--fec-scheme", "rs"],
            vec!["--audio-fec", "xor"],
        ] {
            assert!(
                ReceiverQuality::parse(&args(&values)).is_err(),
                "{values:?}"
            );
        }
    }
    #[test]
    fn stream_request_advertises_desktop_delivery_choices() {
        for (flags, transport, frame_cap, pacing) in [
            (&[][..], "udp", "single", true),
            (
                &[
                    "--video-transport",
                    "quic",
                    "--frame-cap",
                    "off",
                    "--pacing",
                    "off",
                ][..],
                "quic",
                "off",
                false,
            ),
        ] {
            let mut capabilities = ClientCapabilities::default();
            ReceiverQuality::parse(&args(flags))
                .unwrap()
                .apply(&mut capabilities);
            let stream = serde_json::to_value(Action::Stream { capabilities }).unwrap();
            let request = &stream["capabilities"];
            assert_eq!(request["video_transport"], transport);
            assert_eq!(request["frame_cap"], frame_cap);
            assert_eq!(request["pacing"], pacing);
            assert_eq!(
                request["recovery_codecs"],
                serde_json::json!(["h264", "hevc", "av1"])
            );
        }
    }
    #[test]
    fn tv_smooth_delivery_flags_are_parsed() {
        let quality = ReceiverQuality::parse(&args(&[
            "--video-transport",
            "quic",
            "--fec",
            "off",
            "--loss-recovery",
            "wait",
            "--late-window",
            "200",
            "--frame-cap",
            "off",
            "--pacing",
            "off",
            "--early-loss",
            "off",
        ]))
        .unwrap();
        assert_eq!(quality.video_transport.as_deref(), Some("quic"));
        assert_eq!(quality.fec, Some(false));
        assert_eq!(quality.loss_recovery.as_deref(), Some("wait"));
        assert_eq!(quality.late_window_ms, Some(200));
        assert_eq!(quality.frame_cap.as_deref(), Some("off"));
        assert_eq!(quality.pacing, Some(false));
        assert_eq!(quality.early_loss, Some(false));
        for values in [
            vec!["--video-transport", "tcp"],
            vec!["--video-transport", "udp", "--video-transport", "quic"],
            vec!["--loss-recovery", "auto"],
            vec!["--late-window", "19"],
            vec!["--late-window", "201"],
            vec!["--frame-cap"],
            vec!["--pacing", "true"],
            vec!["--early-loss", "yes"],
        ] {
            assert!(
                ReceiverQuality::parse(&args(&values)).is_err(),
                "{values:?}"
            );
        }
    }
    #[test]
    fn invalid_caps_rejected_before_transport() {
        for values in [
            vec!["--width"],
            vec!["--height", "-1"],
            vec!["--width", "63"],
            vec!["--width", "8193"],
            vec!["--height", "8193"],
            vec!["--fps", "0"],
            vec!["--fps", "241"],
            vec!["--fps", "abc"],
            vec!["--width", "1280", "--width", "1920"],
        ] {
            assert!(
                ReceiverQuality::parse(&args(&values)).is_err(),
                "{values:?}"
            );
        }
    }
}

#[cfg(test)]
mod playback_window_tests {
    use super::*;

    #[test]
    fn interactive_playback_defaults_to_fullscreen_with_windowed_opt_out() {
        assert_eq!(
            PlaybackWindowMode::parse(&[]),
            PlaybackWindowMode::Fullscreen
        );
        assert_eq!(
            PlaybackWindowMode::parse(&["--play".into()]),
            PlaybackWindowMode::Fullscreen
        );
        assert_eq!(
            PlaybackWindowMode::parse(&["--play".into(), "--windowed".into()]),
            PlaybackWindowMode::Windowed
        );
    }

    #[test]
    fn headless_wins_over_windowed_in_any_order() {
        for args in [
            vec!["--headless-playback"],
            vec!["--windowed", "--headless-playback"],
            vec!["--headless-playback", "--windowed"],
        ] {
            let args: Vec<String> = args.into_iter().map(String::from).collect();
            assert_eq!(
                PlaybackWindowMode::parse(&args),
                PlaybackWindowMode::Headless
            );
        }
    }

    #[test]
    fn noninteractive_and_legacy_playback_create_no_sdl_window() -> Result<()> {
        if std::env::var_os("MYGS_NO_PLAYBACK_WINDOW_TEST_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "playback_window_tests::noninteractive_and_legacy_playback_create_no_sdl_window",
                    "--nocapture",
                ])
                .env("MYGS_NO_PLAYBACK_WINDOW_TEST_CHILD", "1")
                .env("SDL_VIDEODRIVER", "mygs-intentionally-unavailable")
                .output()?;
            ensure!(
                output.status.success(),
                "no-window regression failed: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(());
        }
        for mode in [
            PlaybackWindowMode::Fullscreen,
            PlaybackWindowMode::Windowed,
            PlaybackWindowMode::Headless,
        ] {
            assert!(mode.create_window(true, true)?.is_none());
            assert!(mode.create_window(false, false)?.is_none());
        }
        assert!(
            PlaybackWindowMode::Headless
                .create_window(true, false)?
                .is_none()
        );
        Ok(())
    }
}
#[cfg(test)]
mod relay_candidate_tests {
    #[test]
    fn edge_is_not_offered_for_native_forwarding() {
        let uevent = |id: &str| format!("DRIVER=playstation\nHID_ID={id}\nHID_NAME=x\n");
        assert!(super::relay_candidate(&uevent("0003:0000054C:00000CE6")));
        assert!(super::relay_candidate(&uevent("0003:0000054C:00000DF2")));
        assert!(super::relay_candidate(&uevent("0005:0000054C:000009CC")));
        assert!(super::relay_candidate(&uevent("0003:0000054C:000005C4")));
        assert!(!super::relay_candidate(&uevent("0003:0000054C:00000BA0")));
        assert!(super::relay_candidate(&uevent("0005:0000054C:00000CE6")));
        assert!(!super::relay_candidate(&uevent("0003:0000045E:00000B12")));
    }
}

#[cfg(test)]
mod stream_delivery_request_tests {
    use super::*;

    #[test]
    fn older_host_stream_builder_omits_new_delivery_fields() {
        let mut capabilities = ClientCapabilities::default();
        ReceiverQuality::parse(&[])
            .unwrap()
            .apply(&mut capabilities);
        let mut full = serde_json::to_value(Action::Stream { capabilities }).unwrap();
        mss_transport::set_frame_timing_fields(&mut full, true, true);
        let mut earlier = full.clone();
        omit_stream_delivery_fields(&mut earlier);
        let mut restored = earlier.clone();
        for field in [
            "video_transport",
            "recovery_codecs",
            "frame_cap",
            "pacing",
            "fec_adaptive",
            "media_sequence",
            "fec_rs",
            "audio_fec",
            "frame_timing",
            "frame_timing_v2",
        ] {
            assert!(earlier["capabilities"].get(field).is_none(), "{field}");
            restored["capabilities"][field] = full["capabilities"].get(field).unwrap().clone();
        }
        assert_eq!(earlier["capabilities"]["fec"], true);
        assert_eq!(restored, full);
    }

    #[test]
    fn packet_size_is_asked_only_off_standard_and_only_from_a_host_that_settles_it() {
        let new = vec![mss_transport::PACKET_SIZE_CAPABILITY.to_string()];
        let entry = |args: &[&str], server: &[String]| {
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            ReceiverQuality::parse(&args).unwrap().packet_entry(server)
        };
        assert_eq!(entry(&[], &new), None);
        assert_eq!(entry(&["--packet-size", "standard"], &new), None);
        assert_eq!(
            entry(&["--packet-size", "auto"], &new).as_deref(),
            Some("max-packet-1392")
        );
        assert_eq!(
            entry(&["--packet-size", "1000"], &new).as_deref(),
            Some("max-packet-1000")
        );
        // An older host never sees the entry.
        assert_eq!(entry(&["--packet-size", "auto"], &[]), None);
        assert!(ReceiverQuality::parse(&["--packet-size".into(), "1500".into()]).is_err());
    }

    #[test]
    fn the_maximum_bitrate_is_listed_only_when_chosen_and_no_host_refuses_it() {
        let quality = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            ReceiverQuality::parse(&args)
        };
        assert_eq!(quality(&[]).unwrap().max_bitrate_entry(), None);
        assert_eq!(
            quality(&["--max-bitrate", "50"])
                .unwrap()
                .max_bitrate_entry()
                .as_deref(),
            Some("max-mbps-50")
        );
        for bad in ["0", "361", "50000", "x"] {
            assert!(quality(&["--max-bitrate", bad]).is_err(), "{bad}");
        }
        // Version skew. The entry is one more string in a list every host that takes the
        // list reads without knowing each entry, so an older one of those just ignores it.
        let caps = ClientCapabilities {
            receiver_capabilities: vec!["max-mbps-50".into()],
            ..Default::default()
        };
        let mut action = serde_json::json!({"type": "stream", "capabilities": caps});
        assert!(serde_json::from_value::<mygs_host::Action>(action.clone()).is_ok());
        // A host from before the list (it refuses unknown fields) never gets the list.
        mss_transport::omit_unsupported_receiver_fields(&mut action, |_| false);
        assert!(
            action["capabilities"]
                .get("receiver_capabilities")
                .is_none()
        );
        assert!(serde_json::from_value::<mygs_host::Action>(action).is_ok());
    }

    #[test]
    fn audio_off_and_ten_ms_frames_are_asked_for_only_when_chosen() {
        let caps = |flags: &[&str]| {
            let flags: Vec<String> = flags.iter().map(|f| f.to_string()).collect();
            let mut caps = ClientCapabilities::default();
            ReceiverQuality::parse(&flags).unwrap().apply(&mut caps);
            (caps.audio, caps.audio_frame_ms)
        };
        assert_eq!(caps(&[]), (None, None));
        assert_eq!(caps(&["--audio", "on", "--audio-frame", "5"]), (None, None));
        assert_eq!(
            caps(&["--audio", "off", "--audio-frame", "10"]),
            (Some(false), Some(10))
        );
        assert!(ReceiverQuality::parse(&["--audio-frame".into(), "20".into()]).is_err());
    }
    #[test]
    fn chroma_and_slices_are_listed_only_when_asked_and_decodable() {
        use mss_media::VideoCodec::{Av1, H264, Hevc};
        let hevc_only = |c| c == Hevc;
        let default = ReceiverQuality::parse(&[]).unwrap();
        assert!(
            default
                .decode_entries(&[H264, Hevc], hevc_only, None)
                .is_empty()
        );
        let asked = ReceiverQuality::parse(&["--chroma".into(), "444".into()]).unwrap();
        assert_eq!(
            asked.decode_entries(&[H264, Hevc, Av1], hevc_only, Some(4)),
            ["chroma-444-hevc", "decode-slices-4"]
        );
        let plain = ReceiverQuality::parse(&["--chroma".into(), "420".into()]).unwrap();
        assert!(plain.decode_entries(&[Hevc], hevc_only, None).is_empty());
        assert!(ReceiverQuality::parse(&["--chroma".into(), "422".into()]).is_err());
    }

    #[test]
    fn invalidate_reports_lost_frames_only_to_a_host_that_lists_it() {
        let quality =
            ReceiverQuality::parse(&["--loss-recovery".into(), "invalidate".into()]).unwrap();
        // Towards any host it still asks for recovery like Request.
        assert!(quality.request_recovery());
        let old = vec![STREAM_DELIVERY_CAPABILITY.to_string()];
        let new = vec![REF_INVALIDATE_CAPABILITY.to_string()];
        assert!(!quality.ref_invalidation(&old));
        assert!(quality.ref_invalidation(&new));
        let request =
            ReceiverQuality::parse(&["--loss-recovery".into(), "request".into()]).unwrap();
        assert!(!request.ref_invalidation(&new));
        assert!(!quality.intra_refresh(&new));
        // Intra refresh reports like Invalidate, and asks for the refresh only of a newer host.
        let refresh =
            ReceiverQuality::parse(&["--loss-recovery".into(), "intra_refresh".into()]).unwrap();
        assert!(refresh.request_recovery());
        assert!(refresh.ref_invalidation(&new) && refresh.intra_refresh(&new));
        assert!(!refresh.ref_invalidation(&old) && !refresh.intra_refresh(&old));
    }

    #[test]
    fn wait_recovery_disables_keyframe_requests_on_the_wire() {
        let quality = ReceiverQuality::parse(&["--loss-recovery".into(), "wait".into()]).unwrap();
        let mut capabilities = ClientCapabilities {
            keyframe_requests: true,
            ..Default::default()
        };
        quality.apply(&mut capabilities);
        assert!(!quality.request_recovery());
        let request = serde_json::to_value(Action::Stream { capabilities }).unwrap();
        assert_eq!(request["capabilities"]["keyframe_requests"], false);
        assert!(request["capabilities"].get("recovery_codecs").is_none());
    }
}
