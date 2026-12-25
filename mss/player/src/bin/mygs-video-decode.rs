//! Offline deterministic reference decode. Explicit libav software decoder only.
//! Input JSON: {codec, format:"RGBA"|"I420", units:[{pts_ns,payload}], samples:[pts]}.
//! Never connects to display/audio/capture devices; every decoded PTS is preserved.
use anyhow::{Context, Result, ensure};
use gstreamer as gst;
use gstreamer_app as app;
use gstreamer_video::{self as video, prelude::*};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
    time::{Duration, Instant},
};
fn private_file(path: &Path) -> Result<fs::File> {
    Ok(fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?)
}
fn bounded_read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0
            && meta.len() <= limit as u64,
        "invalid private diagnostic input"
    );
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "diagnostic input grew beyond limit");
    Ok(bytes)
}
fn main() -> Result<()> {
    let args = std::env::args_os().collect::<Vec<_>>();
    ensure!(
        args.len() == 3,
        "usage: mygs-video-decode REQUEST.json NEW_OUTPUT_DIRECTORY"
    );
    let request: Value =
        serde_json::from_slice(&bounded_read(Path::new(&args[1]), 16 * 1024 * 1024)?)?;
    let output = Path::new(&args[2]);
    ensure!(!output.exists(), "output must be new");
    ensure!(output.is_absolute(), "output must be absolute");
    let parent = output.parent().context("output parent")?;
    for component in parent.ancestors() {
        ensure!(
            !fs::symlink_metadata(component)?.file_type().is_symlink(),
            "output ancestors must not be symlinks"
        );
    }
    let meta = parent.metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "output parent must be private"
    );
    fs::DirBuilder::new().mode(0o700).create(output)?;
    ensure!(
        fs::symlink_metadata(output)?.uid() == unsafe { libc::geteuid() },
        "output UID mismatch"
    );
    let codec = request["codec"].as_str().context("codec required")?;
    let (parser, decoder, media) = match codec {
        "h264" => ("h264parse", "avdec_h264", "video/x-h264"),
        "hevc" => ("h265parse", "avdec_h265", "video/x-h265"),
        _ => anyhow::bail!("unsupported diagnostic codec"),
    };
    let format = request["format"].as_str().context("format required")?;
    ensure!(
        matches!(format, "RGBA" | "I420"),
        "unsupported output format"
    );
    let units = request["units"]
        .as_array()
        .context("units required")?
        .clone();
    ensure!(units.len() <= 14400, "too many diagnostic units");
    let samples = request["samples"]
        .as_array()
        .context("samples required")?
        .iter()
        .map(|v| v.as_u64().context("sample PTS must be u64"))
        .collect::<Result<HashSet<_>>>()?;
    ensure!(samples.len() <= 48, "too many pixel samples");
    gst::init()?;
    let pipeline=gst::parse::launch(&format!("appsrc name=input format=time block=true max-bytes=8388608 ! {parser} ! {decoder} max-threads=1 ! videoconvert ! video/x-raw,format={format} ! appsink name=output sync=false max-buffers=2 drop=false wait-on-eos=false"))?.downcast::<gst::Pipeline>().map_err(|_|anyhow::anyhow!("decode pipeline"))?;
    let input = pipeline
        .by_name("input")
        .unwrap()
        .downcast::<app::AppSrc>()
        .unwrap();
    input.set_caps(Some(
        &format!("{media},stream-format=byte-stream,alignment=au").parse::<gst::Caps>()?,
    ));
    let sink = pipeline
        .by_name("output")
        .unwrap()
        .downcast::<app::AppSink>()
        .unwrap();
    let bus = pipeline.bus().unwrap();
    pipeline.set_state(gst::State::Playing)?;
    let (producer_result, receive_result) = std::sync::mpsc::channel();
    let producer = std::thread::spawn(move || -> Result<()> {
        let result = (|| -> Result<()> {
            for unit in units {
                let pts = unit["pts_ns"].as_u64().context("unit PTS required")?;
                ensure!(pts <= i64::MAX as u64, "PTS outside horizon");
                let payload = bounded_read(
                    Path::new(unit["payload"].as_str().context("unit payload required")?),
                    4 * 1024 * 1024,
                )?;
                ensure!(
                    !payload.is_empty() && payload.len() <= 4 * 1024 * 1024,
                    "AU size invalid"
                );
                let mut buffer = gst::Buffer::from_mut_slice(payload);
                buffer
                    .get_mut()
                    .unwrap()
                    .set_pts(gst::ClockTime::from_nseconds(pts));
                input.push_buffer(buffer)?;
            }
            input.end_of_stream()?;
            Ok(())
        })();
        let _ = producer_result.send(result.as_ref().err().map(ToString::to_string));
        result
    });
    let result = (|| -> Result<()> {
        let mut records = private_file(&output.join("frames.jsonl"))?;
        let deadline = Instant::now() + Duration::from_secs(300);
        let mut disk = 0usize;
        loop {
            ensure!(Instant::now() < deadline, "offline decode deadline");
            if let Ok(Some(error)) = receive_result.try_recv() {
                anyhow::bail!("offline input failed: {error}");
            }
            for message in bus.iter() {
                if let gst::MessageView::Error(e) = message.view() {
                    anyhow::bail!("software decode failed: {}", e.error());
                }
            }
            if let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(100)) {
                let info =
                    video::VideoInfo::from_caps(sample.caps().context("decoded caps missing")?)?;
                let buffer = sample.buffer().context("decoded buffer missing")?;
                let pts = buffer
                    .pts()
                    .context("decoded source PTS missing")?
                    .nseconds();
                let frame = video::VideoFrameRef::from_buffer_ref_readable(buffer, &info)?;
                ensure!(
                    info.width() <= 8192 && info.height() <= 8192,
                    "decoded dimensions exceed diagnostic bound"
                );
                // I420 stores just the unmodified luma plane for source compression metrics.
                let rowbytes = info.width() as usize * if format == "RGBA" { 4 } else { 1 };
                let stride = usize::try_from(frame.plane_stride()[0])?;
                let plane = frame.plane_data(0)?;
                let size = rowbytes
                    .checked_mul(info.height() as usize)
                    .context("decoded sample size overflow")?;
                ensure!(
                    size <= mss_media::diagnostics::MAX_PIXEL_BYTES,
                    "decoded diagnostic pixel bound exceeded"
                );
                let mut bytes = Vec::with_capacity(size);
                for row in 0..info.height() as usize {
                    bytes.extend_from_slice(
                        plane
                            .get(row * stride..row * stride + rowbytes)
                            .context("decoded row bounds")?,
                    );
                }
                let mut record = json!({"pts_ns":pts,"width":info.width(),"height":info.height(),"format":format,"sha256":format!("{:x}",Sha256::digest(&bytes)),"caps":sample.caps().unwrap().to_string()});
                if samples.contains(&pts) {
                    let name = format!("frame-{pts}.bin");
                    disk = disk
                        .checked_add(bytes.len())
                        .context("sample size overflow")?;
                    ensure!(
                        disk <= 512 * 1024 * 1024,
                        "offline sample disk budget exceeded"
                    );
                    private_file(&output.join(&name))?.write_all(&bytes)?;
                    record["payload"] = json!(name);
                }
                serde_json::to_writer(&mut records, &record)?;
                records.write_all(b"\n")?;
            } else if sink.is_eos() {
                break;
            }
            for message in bus.iter() {
                if let gst::MessageView::Error(e) = message.view() {
                    anyhow::bail!("software decode failed: {}", e.error());
                }
            }
        }
        Ok(())
    })();
    // NULL releases a blocked appsrc producer on all error/deadline paths.
    let stopped = pipeline.set_state(gst::State::Null);
    let produced = producer
        .join()
        .map_err(|_| anyhow::anyhow!("decode producer panicked"))?;
    stopped?;
    result?;
    produced?;
    Ok(())
}
