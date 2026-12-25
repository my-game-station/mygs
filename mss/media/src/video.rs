use super::*;

pub fn ffmpeg_encoder(e: &Encoder, codec: VideoCodec) -> &'static str {
    match (e, codec) {
        (Encoder::Nvenc, VideoCodec::H264) => "h264_nvenc",
        (Encoder::Nvenc, VideoCodec::Hevc) => "hevc_nvenc",
        (Encoder::Nvenc, VideoCodec::Av1) => "av1_nvenc",
        (Encoder::Vaapi { .. }, VideoCodec::H264) => "h264_vaapi",
        (Encoder::Vaapi { .. }, VideoCodec::Hevc) => "hevc_vaapi",
        (Encoder::Vaapi { .. }, VideoCodec::Av1) => "av1_vaapi",
        (Encoder::Qsv, VideoCodec::H264) => "h264_qsv",
        (Encoder::Qsv, VideoCodec::Hevc) => "hevc_qsv",
        (Encoder::Qsv, VideoCodec::Av1) => "av1_qsv",
        (Encoder::Amf, VideoCodec::H264) => "h264_amf",
        (Encoder::Amf, VideoCodec::Hevc) => "hevc_amf",
        (Encoder::Amf, VideoCodec::Av1) => "av1_amf",
        // Named for completeness: MyGS encodes Vulkan Video only in GStreamer.
        (Encoder::Vulkan, VideoCodec::H264) => "h264_vulkan",
        (Encoder::Vulkan, VideoCodec::Hevc) => "hevc_vulkan",
        (Encoder::Vulkan, VideoCodec::Av1) => "av1_vulkan",
        (Encoder::Software, VideoCodec::H264) => "libx264",
        (Encoder::Software, VideoCodec::Hevc) => "libx265",
        (Encoder::Software, VideoCodec::Av1) => software_av1_encoder(),
        (Encoder::Auto, _) => unreachable!(),
    }
}
/// FFmpeg low-latency options for Quick Sync and AMF; empty for
/// the other backends, which set their own.
pub fn low_latency_args(e: &Encoder, codec: VideoCodec) -> Vec<&'static str> {
    match e {
        // One frame in flight and a rate control that holds the average frame size.
        Encoder::Qsv => vec![
            "-preset",
            "veryfast",
            "-async_depth",
            "1",
            "-low_delay_brc",
            "1",
        ],
        Encoder::Amf => {
            let mut a = vec![
                "-usage",
                "ultralowlatency",
                "-quality",
                "speed",
                "-rc",
                "cbr",
                "-async_depth",
                "1",
            ];
            // h264_amf repeats its headers by itself; the others need to be told.
            if codec != VideoCodec::H264 {
                a.extend(["-header_insertion_mode", "idr"]);
            }
            a
        }
        _ => vec![],
    }
}
/// Backends the capability probe also tries: Quick Sync with an Intel GPU, AMF with an AMD
/// GPU. `vendors` are PCI vendor ids of the render nodes. Automatic selection never lists
/// them itself.
pub fn extra_probe_backends<S: AsRef<str>>(vendors: &[S]) -> Vec<Encoder> {
    let has = |id: &str| vendors.iter().any(|v| v.as_ref().trim() == id);
    let mut extra = Vec::new();
    if has("0x8086") {
        extra.push(Encoder::Qsv);
    }
    if has("0x1002") {
        extra.push(Encoder::Amf);
    }
    extra
}
/// `encoder_candidates` followed by the optional backends this host's GPUs could have, then
/// Vulkan Video, which the probe tries only when no backend before it encoded.
pub fn probe_candidates() -> Vec<Encoder> {
    let vendors = std::fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
        .filter_map(|e| std::fs::read_to_string(e.path().join("device/vendor")).ok())
        .collect::<Vec<_>>();
    let mut candidates = encoder_candidates();
    candidates.extend(extra_probe_backends(&vendors));
    candidates.push(Encoder::Vulkan);
    candidates
}
/// FFmpeg's software AV1 encoder: SVT-AV1, or libaom only when FFmpeg lacks SVT-AV1
/// An FFmpeg that cannot list its encoders keeps SVT-AV1.
pub fn software_av1_encoder() -> &'static str {
    static CHOSEN: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    CHOSEN.get_or_init(|| {
        let mut command = Command::new("ffmpeg");
        command
            .args(["-hide_banner", "-encoders"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let listed = bounded_output(&mut command, Duration::from_secs(3))
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        pick_software_av1(listed.as_deref())
    })
}
fn pick_software_av1(encoders: Option<&str>) -> &'static str {
    match encoders {
        Some(list) if !list.contains("libsvtav1") && list.contains("libaom-av1") => "libaom-av1",
        _ => "libsvtav1",
    }
}
/// A headless or containerized NVENC setup can have NVIDIA device nodes without
/// a DRM card. A hybrid laptop can expose its NVIDIA card before those nodes exist.
pub fn nvidia_encoder_present() -> bool {
    nvidia_vk_device().is_some() || std::path::Path::new("/dev/nvidiactl").exists()
}

fn va_catalog_supports(output: &str, codec: VideoCodec) -> Option<bool> {
    let (_, catalog) = output.split_once("Supported profile and entrypoints")?;
    let codec_prefix = match codec {
        VideoCodec::H264 => "H264",
        VideoCodec::Hevc => "HEVC",
        VideoCodec::Av1 => "AV1",
    };
    let mut entries = 0;
    for row in catalog.lines().map(str::trim).filter(|row| !row.is_empty()) {
        let (profile, entry) = row.split_once(':')?;
        let profile = profile.trim().strip_prefix("VAProfile")?;
        let entry = entry.trim().strip_prefix("VAEntrypoint")?;
        entries += 1;
        if profile.starts_with(codec_prefix) && entry.starts_with("Enc") {
            return Some(true);
        }
    }
    (entries > 0).then_some(false)
}

/// An optional driver query can rule out an external VA encoder. Missing tools,
/// incomplete catalogs and unfamiliar output defer to the actual encoder probe.
pub fn vaapi_may_encode(device: &str, codec: VideoCodec) -> bool {
    vainfo(device)
        .and_then(|o| va_catalog_supports(&o, codec))
        .unwrap_or(true)
}
fn vainfo(device: &str) -> Option<String> {
    let mut command = Command::new("vainfo");
    command
        .args(["--display", "drm", "--device", device])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    bounded_output(&mut command, Duration::from_millis(300))
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
}
/// The VA driver's version line, for the encoder capability cache key.
pub fn va_driver_version(device: &str) -> Option<String> {
    vainfo(device)?
        .lines()
        .find(|l| l.contains("Driver version"))
        .map(|l| l.trim().to_owned())
}

/// Local hardware backends followed by the software encoder.
pub fn encoder_candidates() -> Vec<Encoder> {
    let mut candidates = Vec::new();
    if nvidia_encoder_present() {
        candidates.push(Encoder::Nvenc);
    }
    if let Ok(entries) = std::fs::read_dir("/dev/dri") {
        let mut devices = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
            .map(|e| e.path())
            .collect::<Vec<_>>();
        devices.sort();
        candidates.extend(devices.into_iter().map(|device| Encoder::Vaapi {
            device: device.to_string_lossy().into_owned(),
        }));
    }
    candidates.push(Encoder::Software);
    candidates
}
/// The small-frame encode both probes run.
fn probe_config(encoder: Encoder, codec: VideoCodec, fps: u32) -> VideoConfig {
    VideoConfig {
        width: 160,
        height: 96,
        fps,
        bitrate_kbps: 500,
        encoder,
        codec,
        container: codec.container(),
        ..Default::default()
    }
}
fn resolve_encoder(e: &Encoder, codec: VideoCodec) -> Result<Encoder> {
    if !matches!(e, Encoder::Auto) {
        return Ok(e.clone());
    }
    for candidate in encoder_candidates() {
        let cfg = probe_config(candidate.clone(), codec, 30);
        let p = build_video_plan(&VideoSource::TestPattern, &cfg, Some(1))?;
        let mut c = p.command()?;
        c.stdout(Stdio::null())
            .stderr(Stdio::null())
            .stdin(Stdio::null());
        if bounded_output(&mut c, Duration::from_secs(5)).is_ok_and(|o| o.status.success()) {
            return Ok(candidate);
        }
    }
    bail!("no {codec:?} backend passed an actual encode probe")
}
fn validate_source(source: &VideoSource) -> Result<()> {
    match source {
        VideoSource::Desktop { .. } => {
            bail!("desktop capture runs only in the native capture pipeline")
        }
        _ => Ok(()),
    }
}
fn encode_args(cfg: &VideoConfig, e: &Encoder) -> Vec<String> {
    let mut a = vec![
        "-an".into(),
        "-vf".into(),
        format!(
            "scale={}:{},format={}{}",
            cfg.width,
            cfg.height,
            if matches!(e, Encoder::Software) {
                "yuv420p"
            } else {
                "nv12"
            },
            if matches!(e, Encoder::Vaapi { .. }) {
                ",hwupload"
            } else {
                ""
            }
        ),
        "-c:v".into(),
        ffmpeg_encoder(e, cfg.codec).into(),
    ];
    match e {
        Encoder::Nvenc => {
            a.extend(["-preset", "p1", "-tune", "ull", "-zerolatency", "1"].map(String::from))
        }
        Encoder::Software => match cfg.codec {
            VideoCodec::H264 => {
                a.extend(["-preset", "ultrafast", "-tune", "zerolatency"].map(String::from))
            }
            VideoCodec::Hevc => a.extend(
                [
                    "-preset",
                    "ultrafast",
                    "-tune",
                    "zerolatency",
                    "-x265-params",
                    "pools=2:frame-threads=2:log-level=error",
                ]
                .map(String::from),
            ),
            VideoCodec::Av1 if software_av1_encoder() == "libaom-av1" => a.extend(
                [
                    "-usage",
                    "realtime",
                    "-cpu-used",
                    "8",
                    "-lag-in-frames",
                    "0",
                ]
                .map(String::from),
            ),
            VideoCodec::Av1 => a.extend(
                ["-preset", "11", "-svtav1-params", "lp=2:pred-struct=1"].map(String::from),
            ),
        },
        _ => a.extend(low_latency_args(e, cfg.codec).into_iter().map(String::from)),
    }
    a.extend([
        "-b:v".into(),
        format!("{}k", cfg.bitrate_kbps),
        "-maxrate".into(),
        format!("{}k", cfg.bitrate_kbps),
        "-bufsize".into(),
        format!("{}k", cfg.bitrate_kbps / 2),
        "-g".into(),
        cfg.fps.to_string(),
        "-bf".into(),
        "0".into(),
    ]);
    a
}
fn mux_args(cfg: &VideoConfig) -> Vec<String> {
    match cfg.container {
        VideoContainer::MpegTs => [
            "-mpegts_flags",
            "resend_headers",
            "-muxdelay",
            "0",
            "-muxpreload",
            "0",
            "-f",
            "mpegts",
        ]
        .map(String::from)
        .to_vec(),
        VideoContainer::AnnexB => vec![
            "-f".into(),
            if cfg.codec == VideoCodec::H264 {
                "h264"
            } else {
                "hevc"
            }
            .into(),
        ],
        VideoContainer::Obu => vec!["-f".into(), "obu".into()],
        VideoContainer::Ivf => vec!["-f".into(), "ivf".into()],
    }
}
pub fn build_video_plan(
    source: &VideoSource,
    cfg: &VideoConfig,
    frames: Option<u32>,
) -> Result<CommandPlan> {
    cfg.validate()?;
    anyhow::ensure!(
        !cfg.hdr,
        "HDR requires the shared-clock Streamscope pipeline"
    );
    validate_source(source)?;
    if let Some(0) = frames {
        bail!("frame count must be positive");
    }
    if matches!(source, VideoSource::OwnedPipeWire { .. }) {
        return build_pipewire_plan(source, cfg, frames);
    }
    let e = resolve_encoder(&cfg.encoder, cfg.codec)?;
    let mut a = ["-hide_banner", "-loglevel", "error", "-nostdin"]
        .map(String::from)
        .to_vec();
    if let Encoder::Vaapi { device } = &e {
        a.extend(["-vaapi_device".into(), device.clone()]);
    }
    match source {
        VideoSource::TestPattern => a.extend([
            "-re".into(),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!(
                "testsrc2=size={}x{}:rate={}",
                cfg.width, cfg.height, cfg.fps
            ),
        ]),
        _ => unreachable!(),
    }
    a.extend(encode_args(cfg, &e));
    if let Some(n) = frames {
        a.extend(["-frames:v".into(), n.to_string()]);
    }
    a.extend(mux_args(cfg));
    a.push("pipe:1".into());
    Ok(CommandPlan {
        pipewire: None,
        program: "ffmpeg".into(),
        args: a,
    })
}
fn build_pipewire_plan(
    source: &VideoSource,
    cfg: &VideoConfig,
    frames: Option<u32>,
) -> Result<CommandPlan> {
    let VideoSource::OwnedPipeWire { target } = source else {
        unreachable!()
    };
    if cfg.container != VideoContainer::MpegTs {
        bail!(
            "single-command PipeWire capture requires MPEG-TS; use spawn_video for AV1/IVF raw bridge"
        );
    }
    let e = resolve_encoder(&cfg.encoder, cfg.codec)?;
    let connection = target.connect()?;
    let mut a = vec!["-q".into(), "pipewiresrc".into()];
    a.extend(connection.gst_arguments());
    a.push("do-timestamp=true".into());
    if let Some(n) = frames {
        a.push(format!("num-buffers={n}"));
    }
    a.extend(
        [
            "!",
            "videoconvert",
            "!",
            "videoscale",
            "!",
            "videorate",
            "!",
        ]
        .map(String::from),
    );
    let (num, den) = cfg.frame_rate();
    a.push(format!(
        "video/x-raw,width={},height={},framerate={num}/{den}",
        cfg.width, cfg.height
    ));
    a.push("!".into());
    match (&e, cfg.codec) {
        (Encoder::Nvenc, VideoCodec::H264) => a.extend([
            "nvh264enc".into(),
            format!("bitrate={}", cfg.bitrate_kbps),
            "zerolatency=true".into(),
        ]),
        (Encoder::Nvenc, VideoCodec::Hevc) => a.extend([
            "nvh265enc".into(),
            format!("bitrate={}", cfg.bitrate_kbps),
            "zerolatency=true".into(),
        ]),
        (Encoder::Software, VideoCodec::H264) => a.extend([
            "x264enc".into(),
            "tune=zerolatency".into(),
            "speed-preset=ultrafast".into(),
            format!("bitrate={}", cfg.bitrate_kbps),
        ]),
        _ => bail!("this codec/backend uses a two-process raw bridge; use spawn_video"),
    }
    a.extend(
        [
            "!",
            if cfg.codec == VideoCodec::H264 {
                "h264parse"
            } else {
                "h265parse"
            },
            "config-interval=-1",
            "!",
            "mpegtsmux",
            "alignment=7",
            "!",
            "fdsink",
            "fd=1",
            "sync=false",
        ]
        .map(String::from),
    );
    Ok(CommandPlan {
        pipewire: Some(connection),
        program: "gst-launch-1.0".into(),
        args: a,
    })
}
fn needs_raw_bridge(cfg: &VideoConfig, available: impl Fn(&str) -> bool) -> bool {
    if cfg.container != VideoContainer::MpegTs {
        return true;
    }
    let codec_plugin = match (&cfg.encoder, cfg.codec) {
        (Encoder::Nvenc, VideoCodec::H264) => "nvh264enc",
        (Encoder::Nvenc, VideoCodec::Hevc) => "nvh265enc",
        (Encoder::Software, VideoCodec::H264) => "x264enc",
        _ => return true,
    };
    let parser = if cfg.codec == VideoCodec::H264 {
        "h264parse"
    } else {
        "h265parse"
    };
    [codec_plugin, parser, "mpegtsmux"]
        .iter()
        .any(|name| !available(name))
}
fn gst_plugin_available(plugin: &str) -> bool {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeMap<String, bool>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(found) = cache.lock().unwrap().get(plugin).copied() {
        return found;
    }
    let mut command = Command::new("gst-inspect-1.0");
    command
        .arg(plugin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let found =
        bounded_output(&mut command, Duration::from_secs(3)).is_ok_and(|o| o.status.success());
    cache.lock().unwrap().insert(plugin.to_owned(), found);
    found
}
pub fn spawn_video(source: &VideoSource, cfg: &VideoConfig) -> Result<OwnedProcess> {
    spawn_video_with_plugins(source, cfg, gst_plugin_available)
}
fn spawn_video_with_plugins(
    source: &VideoSource,
    cfg: &VideoConfig,
    plugins: impl Fn(&str) -> bool,
) -> Result<OwnedProcess> {
    cfg.validate()?;
    anyhow::ensure!(
        !cfg.hdr,
        "HDR requires the shared-clock Streamscope pipeline"
    );
    validate_source(source)?;
    let mut selected = cfg.clone();
    selected.encoder = resolve_encoder(&cfg.encoder, cfg.codec)?;
    if let VideoSource::OwnedPipeWire { target } = source
        && needs_raw_bridge(&selected, plugins)
    {
        return spawn_pipewire_raw(target, &selected);
    }
    build_video_plan(source, &selected, None)?.spawn()
}
fn spawn_pipewire_raw(target: &OwnedPipeWireTarget, cfg: &VideoConfig) -> Result<OwnedProcess> {
    let connection = target.connect()?;
    connection.claim()?;
    let mut command = Command::new("gst-launch-1.0");
    connection.configure_child(&mut command);
    command
        .args(["-q", "pipewiresrc"])
        .args(connection.gst_arguments());
    let mut producer = tokio::process::Command::from(command);
    producer
        .args([
            "do-timestamp=true",
            "!",
            "videoconvert",
            "!",
            "videoscale",
            "!",
            "videorate",
            "!",
            &format!(
                "video/x-raw,format=NV12,width={},height={},framerate={}/{}",
                cfg.width,
                cfg.height,
                cfg.frame_rate().0,
                cfg.frame_rate().1
            ),
            "!",
            "fdsink",
            "fd=1",
            "sync=false",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut producer = producer.spawn()?;
    crate::priority::raise_child(producer.id(), "video producer");
    let mut raw = producer
        .stdout
        .take()
        .context("rawvideo producer pipe unavailable")?;
    let mut a = ["-hide_banner", "-loglevel", "error", "-nostdin"]
        .map(String::from)
        .to_vec();
    if let Encoder::Vaapi { device } = &cfg.encoder {
        a.extend(["-vaapi_device".into(), device.clone()]);
    }
    a.extend([
        "-f".into(),
        "rawvideo".into(),
        "-pixel_format".into(),
        "nv12".into(),
        "-video_size".into(),
        format!("{}x{}", cfg.width, cfg.height),
        "-framerate".into(),
        cfg.fps.to_string(),
        "-i".into(),
        "pipe:0".into(),
    ]);
    a.extend(encode_args(cfg, &cfg.encoder));
    a.extend(mux_args(cfg));
    a.push("pipe:1".into());
    let child = tokio::process::Command::new("ffmpeg")
        .args(a)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            let _ = producer.start_kill();
            return Err(e.into());
        }
    };
    crate::priority::raise_child(child.id(), "video encoder");
    let mut sink = child
        .stdin
        .take()
        .context("encoder input pipe unavailable")?;
    tokio::spawn(async move {
        let _ = tokio::io::copy(&mut raw, &mut sink).await;
    });
    let mut process = OwnedProcess::from(child);
    process.auxiliaries = vec![producer];
    process.pipewire = Some(connection);
    process.guard_owned_source()?;
    Ok(process)
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodecCapability {
    pub codec: VideoCodec,
    pub nvenc_installed: bool,
    pub vaapi_installed: bool,
    pub software_installed: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaCapabilities {
    pub nvenc_available: bool,
    pub vaapi_available: bool,
    pub software_available: bool,
    pub pipewire_plugin_available: bool,
    pub verified_encoders: Vec<String>,
    pub codecs: Vec<CodecCapability>,
}
pub fn probe() -> Result<MediaCapabilities> {
    let o = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .context("ffmpeg unavailable")?;
    if !o.status.success() {
        bail!("ffmpeg encoder probe failed");
    }
    let t = String::from_utf8_lossy(&o.stdout);
    let codecs = [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1]
        .into_iter()
        .map(|codec| CodecCapability {
            codec,
            nvenc_installed: t.contains(ffmpeg_encoder(&Encoder::Nvenc, codec)),
            vaapi_installed: t.contains(ffmpeg_encoder(
                &Encoder::Vaapi {
                    device: String::new(),
                },
                codec,
            )),
            software_installed: t.contains(ffmpeg_encoder(&Encoder::Software, codec)),
        })
        .collect();
    let gst = Command::new("gst-inspect-1.0")
        .arg("pipewiresrc")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    Ok(MediaCapabilities {
        nvenc_available: t.contains("h264_nvenc"),
        vaapi_available: t.contains("h264_vaapi"),
        software_available: t.contains("libx264"),
        pipewire_plugin_available: gst,
        verified_encoders: vec![],
        codecs,
    })
}
pub async fn verify_encoder_for(encoder: Encoder, codec: VideoCodec) -> Result<()> {
    let cfg = probe_config(encoder, codec, 10);
    let p = build_video_plan(&VideoSource::TestPattern, &cfg, Some(2))?;
    let mut c = tokio::process::Command::new(&p.program);
    c.args(&p.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let o = tokio::time::timeout(Duration::from_secs(10), c.output())
        .await
        .context("encoder probe timeout")??;
    if !o.status.success() {
        bail!(
            "{codec:?} encoder probe failed: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    Ok(())
}
pub fn spawn_video_decoder_with_fullscreen(fullscreen: bool) -> Result<OwnedProcess> {
    spawn_ffplay(fullscreen.then_some("-fs").into_iter().chain([
        "-hide_banner",
        "-loglevel",
        "error",
        "-fflags",
        "nobuffer",
        "-flags",
        "low_delay",
        "-framedrop",
        "-probesize",
        "32768",
        "-analyzeduration",
        "0",
        "-i",
        "pipe:0",
    ]))
}

/// Actual encode support, unlike installed plugin names. Re-run when a device or
/// driver changes; this is a small-frame capability test, not a performance guarantee.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodecSupport {
    pub codec: VideoCodec,
    pub usable: bool,
    pub error: Option<String>,
}
pub async fn probe_encoder_codecs(encoder: &Encoder) -> Vec<CodecSupport> {
    let mut results = Vec::new();
    for codec in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1] {
        let outcome = verify_encoder_for(encoder.clone(), codec).await;
        results.push(CodecSupport {
            codec,
            usable: outcome.is_ok(),
            error: outcome.err().map(|e| e.to_string()),
        });
    }
    results
}

#[cfg(test)]
mod plugin_fallback_tests {
    use super::*;
    #[test]
    fn missing_accelerator_or_mux_plugin_selects_same_backend_raw_bridge() {
        let cfg = VideoConfig {
            encoder: Encoder::Nvenc,
            ..Default::default()
        };
        assert!(needs_raw_bridge(&cfg, |_| false));
        assert!(needs_raw_bridge(&cfg, |name| name != "mpegtsmux"));
        assert!(!needs_raw_bridge(&cfg, |_| true));
        let software = VideoConfig {
            encoder: Encoder::Software,
            ..Default::default()
        };
        assert!(needs_raw_bridge(&software, |name| name != "x264enc"));
        assert!(!needs_raw_bridge(&software, |_| true));
        let hevc = VideoConfig {
            encoder: Encoder::Nvenc,
            codec: VideoCodec::Hevc,
            ..Default::default()
        };
        assert!(needs_raw_bridge(&hevc, |name| name != "nvh265enc"));
        assert!(!needs_raw_bridge(&hevc, |_| true));
    }
    #[tokio::test]
    #[ignore = "requires working NVIDIA encode and private gamescope; forced missing plugin affects only this injected probe"]
    async fn missing_gst_nvcodec_still_captures_with_ffmpeg_nvenc() {
        forced_missing_plugin_fixture(Encoder::Nvenc).await;
    }
    #[tokio::test]
    #[ignore = "requires private gamescope; forced missing x264 plugin affects only this injected probe"]
    async fn missing_gst_x264_still_captures_with_ffmpeg_software() {
        forced_missing_plugin_fixture(Encoder::Software).await;
    }
    async fn forced_missing_plugin_fixture(encoder: Encoder) {
        let cfg = VideoConfig {
            width: 320,
            height: 240,
            fps: 30,
            bitrate_kbps: 1500,
            encoder: encoder.clone(),
            ..Default::default()
        };
        verify_encoder_for(encoder, VideoCodec::H264).await.unwrap();
        let args = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-autoexit",
            "-an",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=30",
            "-t",
            "10",
        ]
        .map(String::from)
        .to_vec();
        let mut game = spawn_gamescope("ffplay", &args, &cfg, Presentation::Private, None)
            .await
            .unwrap();
        let mut capture = spawn_video_with_plugins(&game.source, &cfg, |_| false).unwrap();
        assert_eq!(
            capture.auxiliaries.len(),
            1,
            "must use raw producer plus FFmpeg encoder"
        );
        use tokio::io::AsyncReadExt;
        let mut output = capture.take_stdout().unwrap().take(8 * 1024 * 1024);
        let reader = tokio::spawn(async move {
            let mut data = vec![];
            output.read_to_end(&mut data).await.unwrap();
            data
        });
        tokio::time::sleep(Duration::from_millis(1000)).await;
        capture.shutdown().await.unwrap();
        game.process.shutdown().await.unwrap();
        let bytes = reader.await.unwrap();
        assert!(bytes.len() > 1000);
        use std::io::Write;
        let mut decode = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                "pipe:0",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = decode.stdin.take().unwrap();
        let write = std::thread::spawn(move || stdin.write_all(&bytes));
        let decoded = decode.wait_with_output().unwrap();
        write.join().unwrap().unwrap();
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        assert!(decoded.stdout.len() >= 320 * 240 * 3 * 10);
    }
}

#[cfg(test)]
mod va_catalog_tests {
    use super::*;
    #[test]
    fn quick_sync_and_amf_arguments_per_codec() {
        let args = |encoder: Encoder, codec| {
            let cfg = VideoConfig {
                codec,
                ..Default::default()
            };
            encode_args(&cfg, &encoder).join(" ")
        };
        let rate = "-b:v 12000k -maxrate 12000k -bufsize 6000k -g 60 -bf 0";
        let qsv = "-preset veryfast -async_depth 1 -low_delay_brc 1";
        let amf = "-usage ultralowlatency -quality speed -rc cbr -async_depth 1";
        for (encoder, codec, expected) in [
            (Encoder::Qsv, VideoCodec::H264, format!("h264_qsv {qsv}")),
            (Encoder::Qsv, VideoCodec::Hevc, format!("hevc_qsv {qsv}")),
            (Encoder::Qsv, VideoCodec::Av1, format!("av1_qsv {qsv}")),
            (Encoder::Amf, VideoCodec::H264, format!("h264_amf {amf}")),
            (
                Encoder::Amf,
                VideoCodec::Hevc,
                format!("hevc_amf {amf} -header_insertion_mode idr"),
            ),
            (
                Encoder::Amf,
                VideoCodec::Av1,
                format!("av1_amf {amf} -header_insertion_mode idr"),
            ),
        ] {
            // Both take system-memory NV12: no hwupload.
            assert_eq!(
                args(encoder, codec),
                format!("-an -vf scale=1280:720,format=nv12 -c:v {expected} {rate}")
            );
        }
        assert!(low_latency_args(&Encoder::Nvenc, VideoCodec::H264).is_empty());
    }
    #[test]
    fn optional_backends_follow_the_gpu_vendor_and_serialize_by_kind() {
        assert_eq!(extra_probe_backends(&["0x10de\n"]), vec![]);
        assert_eq!(
            extra_probe_backends(&["0x10de", "0x8086\n"]),
            vec![Encoder::Qsv]
        );
        assert_eq!(extra_probe_backends(&["0x1002"]), vec![Encoder::Amf]);
        // Automatic candidates never hold them.
        assert!(
            !encoder_candidates()
                .iter()
                .any(|e| matches!(e, Encoder::Qsv | Encoder::Amf | Encoder::Vulkan))
        );
        assert_eq!(probe_candidates().last(), Some(&Encoder::Vulkan));
        for (kind, encoder) in [
            ("qsv", Encoder::Qsv),
            ("amf", Encoder::Amf),
            ("vulkan", Encoder::Vulkan),
        ] {
            let json = serde_json::json!({ "kind": kind });
            assert_eq!(serde_json::from_value::<Encoder>(json).unwrap(), encoder);
        }
    }
    #[test]
    fn software_av1_is_svt_unless_only_libaom_is_listed() {
        let both = " V..... libsvtav1  SVT-AV1\n V....D libaom-av1  libaom";
        assert_eq!(pick_software_av1(Some(both)), "libsvtav1");
        assert_eq!(
            pick_software_av1(Some(" V....D libaom-av1  libaom")),
            "libaom-av1"
        );
        assert_eq!(pick_software_av1(Some("")), "libsvtav1");
        assert_eq!(pick_software_av1(None), "libsvtav1");
    }
    #[test]
    fn driver_catalog_distinguishes_encode_from_decode_and_unknown() {
        let rows = "vainfo: Supported profile and entrypoints\n VAProfileH264Main : VAEntrypointVLD\n VAProfileHEVCMain10 : VAEntrypointEncSliceLP";
        assert_eq!(va_catalog_supports(rows, VideoCodec::H264), Some(false));
        assert_eq!(va_catalog_supports(rows, VideoCodec::Hevc), Some(true));
        assert_eq!(va_catalog_supports(rows, VideoCodec::Av1), Some(false));
        for unknown in [
            "",
            "no driver",
            "Supported profile and entrypoints",
            "Supported profile and entrypoints\nunrecognized",
        ] {
            assert_eq!(va_catalog_supports(unknown, VideoCodec::Av1), None);
        }
    }
}
