//! Capture-to-delivery latency, CPU and RSS of the capture worker for a test program
//! in a private gamescope. MYGS_BENCH_GPU=1 selects the Gamescope GPU path.
//! usage: gpu_bench SECONDS [program args...]  (default program: vkcube)
use anyhow::Result;
use gst::prelude::*;
use mss_capture::*;
use mss_media::*;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

fn worker_pid() -> Option<u32> {
    let me = std::process::id();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some(tail) = stat.rsplit_once(") ") else {
            continue;
        };
        let fields: Vec<_> = tail.1.split_whitespace().collect();
        if fields.get(1).and_then(|p| p.parse::<u32>().ok()) == Some(me)
            && std::fs::read_link(format!("/proc/{pid}/exe"))
                .is_ok_and(|p| p.file_name().is_some_and(|n| n == "capture-station"))
        {
            return Some(pid);
        }
    }
    None
}
fn cpu_ticks(pid: u32) -> u64 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let f: Vec<_> = stat
        .rsplit_once(") ")
        .map(|t| t.1)
        .unwrap_or("")
        .split_whitespace()
        .collect();
    f.get(11).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
        + f.get(12).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
}
fn rss_kb(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

#[tokio::main]
async fn main() -> Result<()> {
    gst::init()?;
    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);
    let gpu = std::env::var("MYGS_BENCH_GPU").is_ok_and(|v| v == "1");
    let sink = PrivateAudioSink::create(&format!("mygs_bench_{}", std::process::id()))?;
    let hdr = std::env::var("MYGS_BENCH_HDR").as_deref() == Ok("1");
    let cfg = VideoConfig {
        width: if hdr { 3840 } else { 1920 },
        height: if hdr { 2160 } else { 1080 },
        fps: 60,
        bitrate_kbps: 20000,
        encoder: std::env::var("MYGS_BENCH_VAAPI")
            .map(|device| Encoder::Vaapi { device })
            .unwrap_or(Encoder::Nvenc),
        codec: if hdr {
            VideoCodec::Hevc
        } else {
            VideoCodec::H264
        },
        container: VideoContainer::AnnexB,
        hdr,
        idr_on_request: true,
        ..Default::default()
    };
    let mut args: Vec<String> = sink
        .game_environment()
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    let program: Vec<String> = std::env::args().skip(2).collect();
    if program.is_empty() {
        args.extend(["vkcube".into(), "--c".into(), "1000000".into()]);
    } else {
        args.extend(program);
    }
    let compositor = std::env::var_os("MYGS_TEST_GAMESCOPE_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| "gamescope".into());
    let prefer = if std::env::var("MYGS_BENCH_NVIDIA_GAMESCOPE").is_ok_and(|v| v == "1") {
        nvidia_vk_device()
    } else {
        None
    };
    let game = spawn_gamescope_on_gpu(
        &compositor,
        "/usr/bin/env",
        &args,
        &cfg,
        Presentation::Private,
        Some(sink.name()),
        &sink.graph()?,
        prefer.as_deref(),
        Default::default(),
    )
    .await?;
    let mut capture = ClockedCapture::start_with_options(
        &game.source,
        &cfg,
        sink.server(),
        sink.name(),
        CaptureOptions {
            gpu,
            ..Default::default()
        },
    )?;
    let clock = gst::SystemClock::obtain();
    let mut base = capture.clock_base_time_ns();
    let warm = Instant::now() + Duration::from_secs(3);
    let end = warm + Duration::from_secs(secs);
    let (mut lat, mut frames, mut bytes) = (Vec::<f64>::new(), 0u64, 0u64);
    let (mut pid, mut t0, mut c0) = (None, None, 0u64);
    let mut rss = 0u64;
    // MYGS_BENCH_DUMP=<path> writes the encoded Annex B stream for inspection.
    let mut dump = std::env::var_os("MYGS_BENCH_DUMP")
        .map(std::fs::File::create)
        .transpose()?;
    while Instant::now() < end {
        let p = tokio::time::timeout(Duration::from_secs(5), capture.recv())
            .await
            .map_err(|_| anyhow::anyhow!("capture stalled"))??
            .ok_or_else(|| anyhow::anyhow!("capture ended"))?;
        if p.kind != CaptureKind::Video {
            continue;
        }
        if let Some(f) = dump.as_mut() {
            use std::io::Write;
            f.write_all(&p.payload)?;
        }
        base = base.or(capture.clock_base_time_ns());
        if Instant::now() < warm {
            continue;
        }
        if pid.is_none() {
            pid = worker_pid();
            t0 = Some(Instant::now());
            c0 = pid.map(cpu_ticks).unwrap_or(0);
        }
        if let Some(base) = base {
            let now = clock.time();
            lat.push((now.nseconds() as f64 - (base + p.pts_ns) as f64) / 1e6);
        }
        frames += 1;
        bytes += p.payload.len() as u64;
        if let Some(pid) = pid {
            rss = rss.max(rss_kb(pid));
        }
    }
    let wall = t0.map(|t| t.elapsed().as_secs_f64()).unwrap_or(1.0);
    let cpu = pid
        .map(|p| (cpu_ticks(p) - c0) as f64 / 100.0 / wall * 100.0)
        .unwrap_or(f64::NAN);
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let q = |f: f64| {
        lat.get(((lat.len() as f64 * f) as usize).min(lat.len().saturating_sub(1)))
            .copied()
            .unwrap_or(f64::NAN)
    };
    println!(
        "{{\"gpu\":{gpu},\"frames\":{frames},\"fps\":{:.1},\"mbps\":{:.1},\"latency_ms\":{{\"p50\":{:.2},\"p95\":{:.2},\"max\":{:.2}}},\"worker_cpu_pct\":{:.1},\"worker_rss_mb\":{:.0}}}",
        frames as f64 / wall,
        bytes as f64 * 8.0 / wall / 1e6,
        q(0.5),
        q(0.95),
        q(1.0),
        cpu,
        rss as f64 / 1024.0
    );
    capture.stop()?;
    drop(game);
    Ok(())
}
