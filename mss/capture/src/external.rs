//! Packet-exact FFmpeg backend. FRAMECRC tee branch is deliberately first, so
//! encoded size/checksum precede byte payload; no next-AUD/frame lookahead.
use super::*;
use gst_video::prelude::VideoFrameExt;
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self as sync_mpsc, SyncSender},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
const MAX_RAW: usize = 32 * 1024 * 1024;
#[derive(Debug)]
struct Meta {
    index: i64,
    size: usize,
    checksum: u32,
}
fn metadata(line: &str) -> Result<Option<Meta>> {
    ensure!(line.len() <= 1024, "encoder metadata line exceeds1KiB");
    let line = line.trim();
    if line.starts_with('#') || line.is_empty() {
        return Ok(None);
    }
    let fields = line.split(',').map(str::trim).collect::<Vec<_>>();
    ensure!(fields.len() >= 6, "encoder metadata fields missing");
    let stream: i64 = fields[0].parse()?;
    let dts: i64 = fields[1].parse()?;
    let pts: i64 = fields[2].parse()?;
    let duration: i64 = fields[3].parse()?;
    let size: usize = fields[4].parse()?;
    ensure!(
        stream == 0 && pts >= 0 && dts == pts && duration == 1,
        "encoder reordered, duplicated or changed frame timebase"
    );
    ensure!(
        (1..=MAX_CAPTURE_PAYLOAD).contains(&size),
        "encoded packet outside4MiB budget"
    );
    let checksum = u32::from_str_radix(
        fields[5]
            .strip_prefix("0x")
            .context("invalid encoder checksum")?,
        16,
    )?;
    Ok(Some(Meta {
        index: pts,
        size,
        checksum,
    }))
}
fn adler(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (0u32, 0u32);
    for block in bytes.chunks(5552) {
        for value in block {
            a += *value as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}
#[derive(Default)]
struct Ledger {
    pending: VecDeque<u64>,
    last: Option<u64>,
    /// Pictures are skipped since then, with no packet in between.
    full_since: Option<Instant>,
}
impl Ledger {
    /// A packet came out: the PTS of the picture it holds.
    fn encoded(&mut self) -> Option<u64> {
        self.full_since = None;
        self.pending.pop_front()
    }
}
struct RawFrame(Vec<u8>);
#[derive(Clone)]
pub(crate) struct Input {
    send: SyncSender<RawFrame>,
    ledger: Arc<Mutex<Ledger>>,
}
impl Input {
    pub fn submit(&self, sample: &gst::Sample) -> Result<()> {
        let buffer = sample
            .buffer()
            .context("raw external encoder buffer missing")?;
        let pts = buffer
            .pts()
            .context("raw external encoder PTS missing")?
            .nseconds();
        ensure!(pts <= MAX_PTS_NS, "raw external PTS outside horizon");
        let caps = sample.caps().context("raw encoder caps missing")?;
        let info = gst_video::VideoInfo::from_caps(caps)?;
        let bytes_per_pixel = match info.format() {
            gst_video::VideoFormat::Nv12 => 1,
            gst_video::VideoFormat::P01010le => 2,
            _ => bail!("external encoder requires NV12 or P010"),
        };
        let width = info.width() as usize * bytes_per_pixel;
        let height = info.height() as usize;
        let size = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(3))
            .map(|n| n / 2)
            .context("raw frame dimensions overflow")?;
        ensure!(size <= MAX_RAW, "raw fallback frame exceeds32MiB");
        let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info)?;
        let mut data = Vec::with_capacity(size);
        for plane in 0..2 {
            let rows = if plane == 0 { height } else { height / 2 };
            let source = frame.plane_data(plane)?;
            let stride = frame.plane_stride()[plane as usize];
            ensure!(
                stride >= width as i32 && source.len() >= (rows - 1) * stride as usize + width,
                "raw encoder plane layout invalid"
            );
            for row in source.chunks(stride as usize).take(rows) {
                data.extend_from_slice(&row[..width]);
            }
        }
        ensure!(data.len() == size, "raw encoder frame size changed");
        self.queue(pts, data)
    }
    fn queue(&self, pts: u64, data: Vec<u8>) -> Result<()> {
        {
            let mut ledger = self.ledger.lock().unwrap();
            ensure!(
                ledger.last.is_none_or(|last| pts > last),
                "external raw PTS moved backwards"
            );
            // FFmpeg took these frames but encoded none of them yet: skip this picture.
            if ledger.pending.len() >= 8 {
                let since = *ledger.full_since.get_or_insert_with(Instant::now);
                ensure!(
                    since.elapsed() < mode_probe::PROBE_LIMIT,
                    "external encoder keeps its pictures and returns no packet"
                );
                return Ok(());
            }
            ledger.pending.push_back(pts);
            ledger.last = Some(pts);
        }
        match self.send.try_send(RawFrame(data)) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.ledger.lock().unwrap().pending.pop_back();
                // A busy encoder skips this picture; nothing was encoded from it yet.
                if let sync_mpsc::TrySendError::Full(_) = error {
                    return Ok(());
                }
                bail!("external raw input queue closed")
            }
        }
    }
}
pub(crate) struct ExternalEncoder {
    child: Option<Child>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    pub input: Input,
}
impl ExternalEncoder {
    pub fn start(
        video: &VideoConfig,
        send: tokio::sync::mpsc::Sender<CapturePacket>,
        state: Arc<Shared>,
    ) -> Result<Self> {
        let mut descriptors = [-1; 2];
        ensure!(
            unsafe { libc::pipe2(descriptors.as_mut_ptr(), libc::O_CLOEXEC) } == 0,
            "create encoder metadata pipe"
        );
        let read = unsafe { OwnedFd::from_raw_fd(descriptors[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(descriptors[1]) };
        let fd = write.as_raw_fd();
        let mut command = Command::new("ffmpeg");
        command.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        if let Encoder::Vaapi { device } = &video.encoder {
            command.args(["-vaapi_device", device]);
        }
        command.args([
            "-f",
            "rawvideo",
            "-pixel_format",
            if video.is_ten_bit() { "p010le" } else { "nv12" },
            "-video_size",
            &format!("{}x{}", video.width, video.height),
            "-framerate",
            &format!("{}/{}", video.frame_rate().0, video.frame_rate().1),
            "-probesize",
            "32",
            "-analyzeduration",
            "0",
            "-i",
            "pipe:0",
            "-an",
            "-map",
            "0:v",
            "-map_metadata",
            "-1",
        ]);
        let codec = match &video.encoder {
            Encoder::Auto | Encoder::Vulkan => {
                bail!("external common-clock codec/backend unsupported")
            }
            backend => mss_media::ffmpeg_encoder(backend, video.codec),
        };
        if matches!(video.encoder, Encoder::Vaapi { .. }) {
            command.args([
                "-vf",
                if video.is_ten_bit() {
                    "format=p010le,hwupload"
                } else {
                    "format=nv12,hwupload"
                },
                "-async_depth",
                "1",
            ]);
        } else if matches!(video.encoder, Encoder::Software) {
            command.args([
                "-vf",
                if video.is_ten_bit() {
                    "format=yuv420p10le"
                } else {
                    "format=yuv420p"
                },
            ]);
        }
        command.args([
            "-c:v",
            codec,
            "-bf",
            "0",
            "-fps_mode",
            "passthrough",
            "-flags",
            "-global_header",
            "-b:v",
            &format!("{}k", video.bitrate_kbps),
            "-g",
            &video.fps.to_string(),
        ]);
        if !video.hdr {
            // Say what the frames already are; nothing is converted.
            command.args([
                "-colorspace",
                "bt709",
                "-color_primaries",
                "bt709",
                "-color_trc",
                "bt709",
                "-color_range",
                if video.full_range { "pc" } else { "tv" },
            ]);
            if video.ten_bit {
                command.args([
                    "-profile:v",
                    if video.codec == VideoCodec::Av1 {
                        "0"
                    } else {
                        "main10"
                    },
                ]);
            }
        }
        if video.hdr {
            command.args([
                "-profile:v",
                if video.codec == VideoCodec::Av1 {
                    "0"
                } else {
                    "main10"
                },
                "-colorspace",
                "bt2020nc",
                "-color_primaries",
                "bt2020",
                "-color_trc",
                "smpte2084",
                "-color_range",
                "tv",
            ]);
            if video.codec == VideoCodec::Av1 {
                // Software AV1 encoders can omit the transfer and primaries even
                // when set on AVCodecContext. Write them to the sequence OBU.
                command.args(["-bsf:v", "av1_metadata=color_primaries=9:transfer_characteristics=16:matrix_coefficients=9:color_range=tv"]);
            }
        }
        match &video.encoder {
            Encoder::Nvenc => {
                command.args([
                    "-preset",
                    "p1",
                    "-tune",
                    "ull",
                    "-zerolatency",
                    "1",
                    "-rc-lookahead",
                    "0",
                ]);
            }
            Encoder::Software if video.codec == VideoCodec::Av1 && codec == "libaom-av1" => {
                command.args([
                    "-usage",
                    "realtime",
                    "-cpu-used",
                    "8",
                    "-lag-in-frames",
                    "0",
                    "-row-mt",
                    "1",
                    "-threads",
                    "4",
                ]);
                if video.tuning.slices > 0 {
                    command.args([
                        "-tile-columns",
                        &super::encoders::tile_columns_log2(video.tuning.slices).to_string(),
                    ]);
                }
            }
            Encoder::Software if video.codec == VideoCodec::Av1 => {
                // SVT-AV1 real-time mode: low-delay prediction and CBR.
                let mut params = String::from("rtc=1:pred-struct=1:rc=2");
                if video.tuning.slices > 0 {
                    params.push_str(&format!(
                        ":tile-columns={}",
                        super::encoders::tile_columns_log2(video.tuning.slices)
                    ));
                }
                command.args(["-preset", "12", "-svtav1-params", &params]);
            }
            Encoder::Software => {
                command.args([
                    "-threads",
                    "1",
                    "-preset",
                    "ultrafast",
                    "-tune",
                    "zerolatency",
                ]);
                if video.codec == VideoCodec::Hevc {
                    command.args(["-x265-params", "pools=2:frame-threads=1:log-level=error"]);
                }
            }
            // Quick Sync and AMF; nothing for VA-API.
            backend => {
                command.args(mss_media::low_latency_args(backend, video.codec));
            }
        }
        // FFmpeg's generic slice count (x264, NVENC); AV1 tiles are set above.
        if video.tuning.slices > 0 && video.codec != VideoCodec::Av1 {
            command.args(["-slices", &video.tuning.slices.to_string()]);
        }
        command
            .args([
                "-f",
                "tee",
                &format!(
                    "[f=framecrc:flush_packets=1]pipe:{fd}|[f={}:flush_packets=1]pipe:1",
                    match video.codec {
                        VideoCodec::H264 => "h264",
                        VideoCodec::Hevc => "hevc",
                        VideoCodec::Av1 => "data", // preserve packet bytes exactly, including OBU lengths
                    }
                ),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let supervisor = unsafe { libc::getpid() };
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                    || libc::getppid() != supervisor
                {
                    return Err(std::io::Error::other(
                        "capture encoder supervisor unavailable",
                    ));
                }
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child =
            mygs_library::spawner::spawn(command).context("start external clocked encoder")?;
        mss_media::priority::raise_child(Some(child.id()), "external encoder");
        drop(write);
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let ledger = Arc::new(Mutex::new(Ledger::default()));
        let (input_send, input_recv) = sync_mpsc::sync_channel::<RawFrame>(2);
        let input = Input {
            send: input_send,
            ledger: ledger.clone(),
        };
        let errors = Arc::new(Mutex::new(VecDeque::<u8>::new()));
        let tail = errors.clone();
        let error_thread = std::thread::spawn(move || {
            let mut data = [0u8; 1024];
            while let Ok(n) = stderr.read(&mut data) {
                if n == 0 {
                    break;
                }
                let mut tail = tail.lock().unwrap();
                tail.extend(&data[..n]);
                while tail.len() > 4096 {
                    tail.pop_front();
                }
            }
        });
        let writer_stop = stop.clone();
        let writer_state = state.clone();
        let writer = std::thread::spawn(move || {
            while !writer_stop.load(Ordering::Acquire) {
                match input_recv.recv_timeout(Duration::from_millis(10)) {
                    Ok(RawFrame(data)) => {
                        if let Err(error) = stdin.write_all(&data) {
                            if !writer_stop.load(Ordering::Acquire) {
                                writer_state.fail(format!("external encoder input: {error}"));
                            }
                            break;
                        }
                    }
                    Err(sync_mpsc::RecvTimeoutError::Timeout) => {}
                    Err(sync_mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        let codec = video.codec;
        let reader_stop = stop.clone();
        let reader = std::thread::spawn(move || {
            let result = (|| -> Result<()> {
                let mut metadata_reader = BufReader::new(std::fs::File::from(read));
                let mut expected = 0i64;
                let mut headers = 0;
                loop {
                    let mut line = String::new();
                    let n = metadata_reader.by_ref().take(1025).read_line(&mut line)?;
                    ensure!(n > 0, "external encoder ended before capture stop");
                    let Some(meta) = metadata(&line)? else {
                        headers += 1;
                        ensure!(headers < 128, "encoder metadata header budget exceeded");
                        continue;
                    };
                    ensure!(
                        meta.index == expected,
                        "external encoder duplicated/dropped/reordered frame"
                    );
                    expected = expected
                        .checked_add(1)
                        .context("external frame sequence exhausted")?;
                    let mut payload = vec![0u8; meta.size];
                    stdout
                        .read_exact(&mut payload)
                        .context("encoded payload shorter than metadata")?;
                    ensure!(
                        adler(&payload) == meta.checksum,
                        "encoded payload disagrees with metadata checksum/size"
                    );
                    ensure!(
                        codec == VideoCodec::Av1
                            || payload.starts_with(&[0, 0, 1])
                            || payload.starts_with(&[0, 0, 0, 1]),
                        "external packet is not AnnexB"
                    );
                    let pts = ledger
                        .lock()
                        .unwrap()
                        .encoded()
                        .context("encoded packet lacks raw source PTS")?;
                    emit_packet(
                        CaptureKind::Video,
                        pts,
                        is_keyframe(codec, &payload),
                        None,
                        payload,
                        &send,
                        &state,
                    )?;
                }
            })();
            if let Err(error) = result
                && !reader_stop.load(Ordering::Acquire)
            {
                let tail = String::from_utf8_lossy(
                    &errors.lock().unwrap().iter().copied().collect::<Vec<_>>(),
                )
                .into_owned();
                state.fail(format!("external encoder packet failure: {error}; {tail}"));
            }
        });
        Ok(Self {
            child: Some(child),
            stop,
            threads: vec![writer, reader, error_thread],
            input,
        })
    }
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(mut child) = self.child.take() {
            let group = child.id() as i32;
            unsafe {
                libc::kill(-group, libc::SIGTERM);
            }
            let end = Instant::now() + Duration::from_secs(2);
            while child.try_wait().ok().flatten().is_none() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(10));
            }
            unsafe {
                libc::kill(-group, libc::SIGKILL);
            }
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}
impl Drop for ExternalEncoder {
    fn drop(&mut self) {
        self.stop();
    }
}
// The external encoder repeats the sequence header on each AV1 key frame.
fn is_keyframe(codec: VideoCodec, mut unit: &[u8]) -> bool {
    if codec != VideoCodec::Av1 {
        return unit
            .windows(4)
            .filter(|bytes| bytes[..3] == [0, 0, 1])
            .find_map(|bytes| {
                let h264 = codec == VideoCodec::H264;
                let kind = if h264 {
                    bytes[3] & 31
                } else {
                    (bytes[3] >> 1) & 63
                };
                if h264 {
                    (1..=5).contains(&kind).then_some(kind == 5)
                } else {
                    (kind <= 31).then_some((16..=23).contains(&kind))
                }
            })
            .unwrap_or(false);
    }
    while let Some((&header, rest)) = unit.split_first() {
        if header & 0x80 != 0 {
            return false;
        }
        if (header >> 3) & 15 == 1 {
            return true;
        }
        if header & 2 == 0 {
            return false;
        }
        let Some(rest) = rest.get(usize::from(header & 4 != 0)..) else {
            return false;
        };
        let mut size = 0usize;
        let Some(end) = rest.iter().take(5).position(|&byte| byte & 128 == 0) else {
            return false;
        };
        for (i, &byte) in rest[..=end].iter().enumerate() {
            let Some(part) = usize::try_from(u64::from(byte & 127) << (i * 7)).ok() else {
                return false;
            };
            size |= part;
        }
        let Some(next) = rest.get(end + 1..).and_then(|rest| rest.get(size..)) else {
            return false;
        };
        unit = next;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn marks_independent_access_units_for_all_external_codecs() {
        for (codec, key, delta) in [
            (
                VideoCodec::H264,
                vec![0, 0, 1, 0x67, 0, 0, 1, 0x65],
                vec![0, 0, 1, 0x41],
            ),
            (
                VideoCodec::Hevc,
                vec![0, 0, 0, 1, 0x40, 0, 0, 1, 0x26],
                vec![0, 0, 1, 2],
            ),
            (
                VideoCodec::Av1,
                vec![0x12, 0, 0x0a, 1, 0],
                vec![0x12, 0, 0x32, 1, 0],
            ),
        ] {
            assert!(is_keyframe(codec, &key));
            assert!(!is_keyframe(codec, &delta));
        }
    }
    #[test]
    fn validates_local_packet_metadata_and_checksum() {
        let m = metadata("0,0,0,1,830,0x85383d7f,S=1,Quality stats,8,0x1")
            .unwrap()
            .unwrap();
        assert_eq!(m.size, 830);
        assert!(metadata("0,0,1,1,830,0x1").is_err());
        assert!(metadata("0,0,0,1,99999999,0x1").is_err());
        assert_eq!(adler(b""), 0);
        assert_eq!(adler(b"Wikipedia"), 0x11dd0397);
    }
    #[test]
    fn a_full_raw_queue_skips_the_frame_and_a_closed_one_fails() {
        let (send, receive) = sync_mpsc::sync_channel(2);
        let input = Input {
            send,
            ledger: Default::default(),
        };
        for pts in 1..=3 {
            input.queue(pts, vec![0]).unwrap();
        }
        assert_eq!(input.ledger.lock().unwrap().pending, [1, 2]);
        // FFmpeg reads ahead: the channel is empty while the frames still wait in it.
        for pts in 4..=12 {
            receive.try_iter().for_each(drop);
            input.queue(pts, vec![0]).unwrap();
        }
        assert_eq!(
            input.ledger.lock().unwrap().pending,
            [1, 2, 4, 5, 6, 7, 8, 9]
        );
        assert!(input.queue(9, vec![0]).is_err());
        // One that never gives a packet fails, so the capture's own fallback runs.
        let silent_since = Instant::now() - mode_probe::PROBE_LIMIT;
        input.ledger.lock().unwrap().full_since = Some(silent_since);
        assert!(input.queue(13, vec![0]).is_err());
        assert_eq!(input.ledger.lock().unwrap().encoded(), Some(1));
        receive.try_iter().for_each(drop);
        input.queue(14, vec![0]).unwrap();
        input.queue(15, vec![0]).unwrap();
        input.ledger.lock().unwrap().pending.truncate(2);
        drop(receive);
        assert!(input.queue(16, vec![0]).is_err());
        assert_eq!(input.ledger.lock().unwrap().pending, [2, 4]);
    }
}

#[cfg(test)]
mod immediate_tests {
    use super::*;
    #[tokio::test]
    async fn one_raw_frame_returns_complete_au_without_next_frame_or_eof() {
        immediate(Encoder::Software, VideoCodec::H264, false).await;
        immediate(Encoder::Software, VideoCodec::Av1, false).await;
        immediate(Encoder::Software, VideoCodec::Av1, true).await;
        immediate(Encoder::Software, VideoCodec::Hevc, true).await;
    }
    #[tokio::test]
    #[ignore = "requires actual Intel VAAPI renderD129; no display or audio"]
    async fn intel_h264_hevc_one_frame_has_no_lookahead() {
        for codec in [VideoCodec::H264, VideoCodec::Hevc] {
            immediate(
                Encoder::Vaapi {
                    device: "/dev/dri/renderD129".into(),
                },
                codec,
                false,
            )
            .await;
        }
    }
    async fn immediate(encoder_type: Encoder, codec: VideoCodec, hdr: bool) {
        gst::init().unwrap();
        let config = VideoConfig {
            width: 160,
            height: 96,
            fps: 30,
            bitrate_kbps: 800,
            encoder: encoder_type,
            codec,
            container: if codec == VideoCodec::Av1 {
                mss_media::VideoContainer::Obu
            } else {
                mss_media::VideoContainer::AnnexB
            },
            hdr,
            ..Default::default()
        };
        let (send, mut recv) = tokio::sync::mpsc::channel(4);
        let state = Arc::new(Shared {
            hdr_codec: hdr.then_some(codec),
            ..Default::default()
        });
        let mut encoder = ExternalEncoder::start(&config, send, state.clone()).unwrap();
        let pixels = if hdr {
            let mut p010 = (401u16 << 6).to_le_bytes().repeat(160 * 96);
            p010.extend((512u16 << 6).to_le_bytes().repeat(160 * 96 / 2));
            p010
        } else {
            let mut nv12 = vec![16u8; 160 * 96];
            nv12.extend(vec![128u8; 160 * 96 / 2]);
            nv12
        };
        let mut buffer = gst::Buffer::from_mut_slice(pixels);
        buffer
            .make_mut()
            .set_pts(gst::ClockTime::from_mseconds(123));
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", if hdr { "P010_10LE" } else { "NV12" })
            .field("width", 160i32)
            .field("height", 96i32)
            .field("framerate", gst::Fraction::new(30, 1))
            .build();
        let sample = gst::Sample::builder().buffer(&buffer).caps(&caps).build();
        encoder.input.submit(&sample).unwrap();
        let packet = tokio::time::timeout(Duration::from_secs(1), recv.recv())
            .await
            .expect("must not await second frame/EOF")
            .unwrap();
        assert_eq!(packet.pts_ns, 123_000_000);
        assert_eq!(packet.kind, CaptureKind::Video);
        state.check().unwrap();
        encoder.stop();
        let mut decode = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                match codec {
                    VideoCodec::H264 => "h264",
                    VideoCodec::Hevc => "hevc",
                    VideoCodec::Av1 => "obu",
                },
                "-i",
                "pipe:0",
                "-pix_fmt",
                if hdr { "yuv420p10le" } else { "gray" },
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        decode
            .stdin
            .take()
            .unwrap()
            .write_all(&packet.payload)
            .unwrap();
        let decoded = decode.wait_with_output().unwrap();
        assert!(
            decoded.status.success(),
            "{codec:?}: {}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        if hdr {
            // The key frame carries the HDR10 metadata a decoder exports as frame side data.
            let format = if codec == VideoCodec::Av1 {
                "obu"
            } else {
                "hevc"
            };
            let mut probe = Command::new("ffprobe")
                .args(["-v", "error", "-f", format, "-i", "pipe:0"])
                .args(["-show_frames", "-of", "json"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = probe.stdin.take().unwrap();
            input.write_all(&packet.payload).unwrap();
            drop(input);
            let frames = String::from_utf8(probe.wait_with_output().unwrap().stdout).unwrap();
            let needles = [
                "Mastering display metadata",
                "Content light level metadata",
                "\"max_content\": 1000",
            ];
            for needle in needles {
                assert!(frames.contains(needle), "{codec:?} lacks {needle}");
            }
            assert_eq!(decoded.stdout.len(), 160 * 96 * 3);
            let center = (48 * 160 + 80) * 2;
            let luma = u16::from_le_bytes(decoded.stdout[center..center + 2].try_into().unwrap());
            assert!(luma.abs_diff(401) <= 2, "decoded luma {luma}");
        } else {
            assert_eq!(decoded.stdout.len(), 160 * 96);
        }
    }
}
