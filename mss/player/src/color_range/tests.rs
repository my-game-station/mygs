use super::*;
use gstreamer_app as app;
use std::process::Command;
fn encoded(range: Option<&str>, id: u32) -> Vec<u8> {
    let mut command = Command::new("ffmpeg");
    command.args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=64x64:rate=1",
        "-frames:v",
        "1",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-tune",
        "zerolatency",
        "-pix_fmt",
        "yuv420p",
        "-x264-params",
    ]);
    command.arg(format!("aud=1:repeat-headers=1:sps-id={id}"));
    if let Some(range) = range {
        command.args([
            "-color_range",
            range,
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
        ]);
    }
    let output = command.args(["-f", "h264", "pipe:1"]).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}
fn nals(data: &[u8]) -> Vec<Vec<u8>> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        let prefix = if data[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if data[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        starts.push((i, i + prefix));
        i += prefix;
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, &(_, start))| {
            data[start..starts.get(i + 1).map_or(data.len(), |(p, _)| *p)].to_vec()
        })
        .collect()
}
fn annex(nals: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    nals.into_iter()
        .flat_map(|n| [vec![0, 0, 0, 1], n].concat())
        .collect()
}
#[test]
fn validated_reader_handles_full_limited_default_and_actual_slice_sps() {
    gst::init().unwrap();
    let full = encoded(Some("pc"), 0);
    let limited = encoded(Some("tv"), 1);
    let default = encoded(None, 0);
    let mut reader = Reader::new().unwrap();
    assert_eq!(
        reader.read(&full).unwrap().range,
        VideoColorRange::Range0_255
    );
    assert_eq!(
        reader.read(&limited).unwrap().range,
        VideoColorRange::Range16_235
    );
    let inferred = reader.read(&default).unwrap();
    assert_eq!(inferred.range, VideoColorRange::Range16_235);
    assert!(inferred.inferred);
    let full_nals = nals(&full);
    let limited_nals = nals(&limited);
    let parameters = full_nals
        .iter()
        .filter(|n| matches!(n[0] & 31, 7 | 8))
        .cloned()
        .chain(
            limited_nals
                .iter()
                .filter(|n| matches!(n[0] & 31, 7 | 8))
                .cloned(),
        );
    let mixed = annex(parameters.chain(full_nals.iter().filter(|n| n[0] & 31 == 5).cloned()));
    assert_eq!(
        reader.read(&mixed).unwrap().range,
        VideoColorRange::Range0_255,
        "last SPS was limited, actual slice references full SPS0"
    );
    assert!(reader.read(&[0, 0, 0, 1, 0x67, 0xff]).is_none());
    let slice = annex(full_nals.into_iter().filter(|n| n[0] & 31 == 5));
    assert!(
        reader.read(&slice).is_none(),
        "parse failure must clear parameter cache"
    );
    reader.read(&full).unwrap();
    assert!(reader.read(&vec![0; 4 * 1024 * 1024 + 1]).is_none());
    assert!(
        reader.read(&slice).is_none(),
        "out-of-bound input must invalidate parser state too"
    );
}
#[test]
fn metadata_repair_preserves_explicit_range_and_all_other_fields() {
    gst::init().unwrap();
    let unknown = "video/x-raw(memory:VAMemory),format=NV12,width=64,height=64,colorimetry=0:3:5:1"
        .parse::<gst::Caps>()
        .unwrap();
    let limited = Observation {
        range: VideoColorRange::Range16_235,
        inferred: false,
    };
    let fixed = repair_caps(&unknown, Some(limited)).unwrap();
    let expected = "video/x-raw(memory:VAMemory),format=NV12,width=64,height=64,colorimetry=bt709"
        .parse::<gst::Caps>()
        .unwrap();
    assert_eq!(fixed, expected);
    for range in ["1:3:5:1", "2:3:5:1"] {
        let caps = format!("video/x-raw,format=NV12,colorimetry={range}")
            .parse::<gst::Caps>()
            .unwrap();
        assert!(repair_caps(&caps, Some(limited)).is_none());
    }
    assert!(repair_caps(&unknown, None).is_none());
}
#[test]
fn queued_old_frames_use_their_own_sps_range_and_unknown_falls_back_without_stale_range() {
    gst::init().unwrap();
    let pipeline=gst::parse::launch("appsrc name=input format=time ! videoconvert name=vconvert ! video/x-raw,format=RGBA ! appsink name=output sync=false wait-on-eos=false").unwrap().downcast::<gst::Pipeline>().unwrap();
    let input = pipeline
        .by_name("input")
        .unwrap()
        .downcast::<app::AppSrc>()
        .unwrap();
    let output = pipeline
        .by_name("output")
        .unwrap()
        .downcast::<app::AppSink>()
        .unwrap();
    let original_caps="video/x-raw(memory:SystemMemory),format=NV12,width=64,height=64,framerate=1/1,pixel-aspect-ratio=1/1,interlace-mode=progressive,colorimetry=0:3:5:1".parse::<gst::Caps>().unwrap();
    input.set_caps(Some(&original_caps));
    let mut repair = Repair::new(&pipeline).unwrap();
    repair.input(&encoded(Some("tv"), 0), 10);
    repair.input(&encoded(Some("pc"), 0), 20);
    repair.input(&encoded(Some("tv"), 0), 30);
    repair.input(&[0, 0, 1, 0x67, 0xff], 40);
    repair.input(&encoded(Some("tv"), 0), 50);
    let observed_caps = Arc::new(Mutex::new(Vec::new()));
    let observed = observed_caps.clone();
    pipeline
        .by_name("vconvert")
        .unwrap()
        .static_pad("sink")
        .unwrap()
        .add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
            if info.buffer().is_some_and(|b| b.pts().is_none()) {
                observed.lock().unwrap().push(pad.current_caps().unwrap());
            }
            gst::PadProbeReturn::Ok
        });
    pipeline.set_state(gst::State::Playing).unwrap();
    for pts in [
        Some(10),
        None,
        Some(20),
        None,
        Some(30),
        None,
        Some(40),
        Some(50),
    ] {
        let mut bytes = vec![16; 64 * 64];
        bytes.extend(vec![128; 64 * 64 / 2]);
        let mut buffer = gst::Buffer::from_mut_slice(bytes);
        buffer
            .get_mut()
            .unwrap()
            .set_pts(pts.map(gst::ClockTime::from_nseconds));
        input.push_buffer(buffer).unwrap();
    }
    input.end_of_stream().unwrap();
    let mut pixels = Vec::new();
    for _ in 0..8 {
        let sample = output
            .try_pull_sample(gst::ClockTime::from_seconds(2))
            .expect("converted sample");
        let map = sample.buffer().unwrap().map_readable().unwrap();
        pixels.push((
            sample.buffer().unwrap().pts().map(|p| p.nseconds()),
            map[..4].to_vec(),
        ));
    }
    pipeline.set_state(gst::State::Null).unwrap();
    assert_eq!(
        pixels,
        [
            (Some(10), vec![0, 0, 0, 255]),
            (None, vec![16, 16, 16, 255]),
            (Some(20), vec![16, 16, 16, 255]),
            (None, vec![16, 16, 16, 255]),
            (Some(30), vec![0, 0, 0, 255]),
            (None, vec![16, 16, 16, 255]),
            (Some(40), vec![16, 16, 16, 255]),
            (Some(50), vec![0, 0, 0, 255])
        ]
    );
    let seen = observed_caps.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert!(
        seen.iter().all(|caps| *caps == original_caps),
        "missing PTS must restore all original caps and features"
    );
}

fn probe(decoder: &str, data: &[u8], correct: bool) -> Result<(Vec<u8>, String)> {
    use gstreamer_video::prelude::*;
    let conversion = if correct {
        // Through I420, as the software reference, so only the range can differ.
        "videoconvert name=vconvert ! video/x-raw,format=I420 ! videoconvert"
    } else {
        "videoconvert name=vconvert"
    };
    let pipeline=gst::parse::launch(&format!("appsrc name=input format=time ! h264parse ! {decoder} ! {conversion} ! video/x-raw,format=RGBA ! appsink name=output sync=false max-buffers=2 wait-on-eos=false"))?.downcast::<gst::Pipeline>().map_err(|_|anyhow::anyhow!("probe pipeline"))?;
    let mut repair = correct.then(|| Repair::new(&pipeline)).transpose()?;
    let result = (|| -> Result<(Vec<u8>, String)> {
        let input = pipeline
            .by_name("input")
            .unwrap()
            .downcast::<app::AppSrc>()
            .unwrap();
        let output = pipeline
            .by_name("output")
            .unwrap()
            .downcast::<app::AppSink>()
            .unwrap();
        input.set_caps(Some(
            &"video/x-h264,stream-format=byte-stream,alignment=au".parse::<gst::Caps>()?,
        ));
        if let Some(repair) = &mut repair {
            repair.input(data, 0);
        }
        pipeline.set_state(gst::State::Playing)?;
        let mut buffer = gst::Buffer::from_mut_slice(data.to_vec());
        buffer.get_mut().unwrap().set_pts(gst::ClockTime::ZERO);
        input.push_buffer(buffer)?;
        input.end_of_stream()?;
        let sample = output
            .try_pull_sample(gst::ClockTime::from_seconds(5))
            .context("offline probe produced no frame")?;
        let info = gstreamer_video::VideoInfo::from_caps(sample.caps().context("probe caps")?)?;
        let frame = gstreamer_video::VideoFrameRef::from_buffer_ref_readable(
            sample.buffer().context("probe buffer")?,
            &info,
        )?;
        let size = info.width() as usize * info.height() as usize * 4;
        anyhow::ensure!(
            size <= mss_media::diagnostics::MAX_PIXEL_BYTES,
            "probe pixel bound"
        );
        let stride = usize::try_from(frame.plane_stride()[0])?;
        let plane = frame.plane_data(0)?;
        let mut packed = Vec::with_capacity(size);
        for y in 0..info.height() as usize {
            packed.extend_from_slice(
                plane
                    .get(y * stride..y * stride + info.width() as usize * 4)
                    .context("probe row bounds")?,
            );
        }
        Ok((packed, sample.caps().unwrap().to_string()))
    })();
    let stopped = pipeline.set_state(gst::State::Null);
    stopped?;
    result
}
#[test]
#[ignore = "Root-only explicit VA offline probe; requires private input/output paths, no display/audio/game"]
fn offline_hardware_probe() -> Result<()> {
    use std::{
        fs,
        io::{Read, Write},
        os::unix::fs::{MetadataExt, OpenOptionsExt},
        path::PathBuf,
    };
    gst::init()?;
    let input = PathBuf::from(
        std::env::var_os("MYGS_COLOR_PROBE_INPUT")
            .context("set MYGS_COLOR_PROBE_INPUT to a private single-AU file")?,
    );
    let output = PathBuf::from(
        std::env::var_os("MYGS_COLOR_PROBE_OUTPUT")
            .context("set MYGS_COLOR_PROBE_OUTPUT to a new private JSON file")?,
    );
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(input)?;
    let meta = file.metadata()?;
    anyhow::ensure!(
        meta.is_file()
            && meta.len() <= 4 * 1024 * 1024
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0,
        "invalid private probe input"
    );
    let mut data = Vec::new();
    file.take(4 * 1024 * 1024 + 1).read_to_end(&mut data)?;
    anyhow::ensure!(data.len() <= 4 * 1024 * 1024, "probe input grew");
    let parent = output.parent().context("probe output parent")?;
    anyhow::ensure!(output.is_absolute(), "probe output must be absolute");
    for path in parent.ancestors() {
        anyhow::ensure!(
            !fs::symlink_metadata(path)?.file_type().is_symlink(),
            "probe output ancestor symlink"
        );
    }
    let meta = parent.metadata()?;
    anyhow::ensure!(
        meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "probe output parent must be owner-only"
    );
    let range = Reader::new()?
        .read(&data)
        .context("validated active SPS range unavailable")?;
    let (reference, reference_caps) = probe("avdec_h264 max-threads=1", &data, false)?;
    let (before, before_caps) = probe("vah264dec", &data, false)?;
    let (after, after_caps) = probe("vah264dec", &data, true)?;
    anyhow::ensure!(
        reference.len() == before.len() && reference.len() == after.len(),
        "probe output layout mismatch"
    );
    let maximum = |other: &[u8]| {
        reference
            .iter()
            .zip(other)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0)
    };
    let result = serde_json::json!({"range":format!("{:?}",range.range),"inferred_default":range.inferred,"probe_pts_ns":0,"timestamp_note":"synthetic offline probe timestamp; original AU bytes unchanged","software_first_rgba":&reference[..4],"hardware_before_first_rgba":&before[..4],"hardware_after_first_rgba":&after[..4],"max_error_before":maximum(&before),"max_error_after":maximum(&after),"software_caps":reference_caps,"hardware_before_caps":before_caps,"hardware_after_caps":after_caps});
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(output)?;
    serde_json::to_writer_pretty(&mut file, &result)?;
    file.write_all(b"\n")?;
    println!("{result}");
    anyhow::ensure!(
        maximum(&after) <= 4,
        "hardware color remains outside small conversion-rounding tolerance"
    );
    Ok(())
}

#[test]
fn queued_metadata_is_bounded_and_an_ambiguous_pts_has_none() {
    gst::init().unwrap();
    let pipeline = gst::parse::launch("appsrc ! videoconvert name=vconvert ! fakesink")
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
    let mut repair = Repair::new(&pipeline).unwrap();
    let data = encoded(Some("tv"), 0);
    for pts in 0..129 {
        repair.input(&data, pts);
    }
    {
        let state = repair.state.lock().unwrap();
        assert_eq!(state.frames.len(), 128);
        assert!(!state.frames.contains_key(&0));
        assert!(state.frames.contains_key(&128));
    }
    repair.input(&encoded(Some("pc"), 0), 128);
    assert!(
        !repair.state.lock().unwrap().frames.contains_key(&128),
        "ambiguous PTS must not recolor a queued older frame"
    );
}

#[test]
fn pps_prefix_preflight_blocks_fmo_before_any_declared_map_allocation() {
    unsafe extern "C" {
        fn mygs_h264_pps_admitted(data: *const u8, size: usize) -> i32;
    }
    fn ue(value: u32) -> String {
        let digits = format!("{:b}", u64::from(value) + 1);
        "0".repeat(digits.len() - 1) + &digits
    }
    fn pps(pps_id: u32, sps_id: u32, groups: u32, tail: &str) -> Vec<u8> {
        let mut bits = ue(pps_id) + &ue(sps_id) + "00" + &ue(groups) + tail + "1";
        while !bits.len().is_multiple_of(8) {
            bits.push('0');
        }
        let raw = bits
            .as_bytes()
            .chunks(8)
            .map(|c| c.iter().fold(0u8, |v, b| (v << 1) | (b - b'0')));
        let mut out = vec![0x68];
        let mut zeros = 0;
        for byte in raw {
            if zeros == 2 && byte <= 3 {
                out.push(3);
                zeros = 0;
            }
            out.push(byte);
            zeros = if byte == 0 { zeros + 1 } else { 0 };
        }
        out
    }
    let admitted = |nal: &[u8]| unsafe { mygs_h264_pps_admitted(nal.as_ptr(), nal.len()) == 1 };
    assert!(admitted(&pps(0, 0, 0, "")));
    assert!(admitted(&pps(255, 31, 0, "")));
    assert!(!admitted(&pps(u32::MAX, 0, 0, "")));
    assert!(!admitted(&pps(256, 0, 0, "")));
    assert!(!admitted(&pps(0, 32, 0, "")));
    // Do not pass this large declaration to Reader/full GStreamer parsing. The
    // production preflight itself must refuse it without an allocation.
    let huge = pps(0, 0, 1, &(ue(6) + &ue(500_000_000)));
    assert!(huge.len() < 32);
    assert!(!admitted(&huge));
    for nal in [
        vec![],
        vec![0x68],
        vec![0x68, 0x80],
        vec![0x68, 0xc0],
        vec![0x68, 0, 0, 3],
        vec![0x68, 0, 0, 3, 4],
        vec![0x68, 0, 0, 3, 1, 0, 0, 3, 0],
        vec![0x68; 4097],
    ] {
        assert!(!admitted(&nal));
    }
    let escaped_tail = pps(0, 0, 0, &ue(1 << 30));
    assert!(escaped_tail.windows(3).any(|v| v == [0, 0, 3]));
    assert!(
        admitted(&escaped_tail),
        "guard must not replace full parsing of later syntax"
    );
    gst::init().unwrap();
    let full = encoded(Some("pc"), 0);
    let mut reader = Reader::new().unwrap();
    reader.read(&full).unwrap();
    // Small FMO declaration is safe even if a future regression reordered the
    // full parser call. The enormous declaration above is preflight-only.
    let small = pps(0, 0, 1, &(ue(6) + &ue(3) + "0000"));
    assert!(!admitted(&small));
    assert!(reader.read(&annex([small])).is_none());
    let headerless = annex(nals(&full).into_iter().filter(|n| n[0] & 31 == 5));
    assert!(
        reader.read(&headerless).is_none(),
        "failed prefix admission must invalidate cached parameters"
    );
}
