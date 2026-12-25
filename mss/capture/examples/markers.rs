//! Records only a private synthetic A/V source with source PTS for timing analysis.
use anyhow::{Context, Result, ensure};
use gst::prelude::*;
use mss_capture::*;
use mss_media::*;
use std::{
    io::Write,
    path::PathBuf,
    time::{Duration, Instant},
};
const GRAPH: &str = "color=c=black:s=320x180:r=30,drawbox=color=white:t=fill:enable='lt(mod(t,1),0.1)'[out0];aevalsrc=exprs='if(lt(mod(t,1),0.1),0.4*sin(2*PI*440*t),0)':s=48000[out1]";
fn parent_clock() -> Result<gst::Clock> {
    gst::init()?;
    Ok(gst::SystemClock::obtain())
}

#[tokio::main]
async fn main() -> Result<()> {
    let parent_clock = parent_clock()?;
    let output = PathBuf::from(
        std::env::args()
            .nth(1)
            .context("usage: markers NEW_OUTPUT_DIRECTORY")?,
    );
    std::fs::create_dir(&output)?;
    let sink = PrivateAudioSink::create(&format!("mygs_clock_marker_{}", std::process::id()))?;
    let cfg = VideoConfig {
        width: 320,
        height: 180,
        fps: 30,
        bitrate_kbps: 1500,
        encoder: match std::env::var("MYGS_PROBE_ENCODER").ok().as_deref() {
            Some("vaapi") => Encoder::Vaapi {
                device: std::env::var("MYGS_PROBE_DRM_DEVICE")
                    .unwrap_or_else(|_| "/dev/dri/renderD129".into()),
            },
            Some("software") => Encoder::Software,
            _ => Encoder::Nvenc,
        },
        codec: if std::env::var("MYGS_PROBE_CODEC").ok().as_deref() == Some("hevc") {
            VideoCodec::Hevc
        } else {
            VideoCodec::H264
        },
        container: VideoContainer::AnnexB,
        ..Default::default()
    };
    if let Some(trace) = std::env::var_os("MYGS_CAPTURE_TIMING_FILE") {
        std::fs::write(&trace, "")?;
    }
    let graph = std::env::var("MYGS_PROBE_GRAPH").unwrap_or_else(|_| GRAPH.to_owned());
    let mut args = sink
        .game_environment()
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>();
    if std::env::var("MYGS_PROBE_PRODUCER").ok().as_deref() == Some("native") {
        args.extend(["/usr/bin/python3".to_owned(),"-c".to_owned(),"import os,sys; fd=os.open(sys.argv[2],os.O_WRONLY|os.O_CREAT|os.O_TRUNC,0o600);os.dup2(fd,2);os.execv(sys.argv[1],[sys.argv[1]])".to_owned(),std::env::current_exe()?.with_file_name("av_producer").to_string_lossy().into_owned(),output.join("producer.stderr").to_string_lossy().into_owned()]);
    } else if std::env::var("MYGS_PROBE_PRODUCER").ok().as_deref() == Some("sdl") {
        args.extend([
            std::env::var("MYGS_PROBE_SDL_BINARY")
                .unwrap_or_else(|_| "/tmp/mygs-sdl-vsync-probe".into()),
            output
                .join("sdl-frames.jsonl")
                .to_string_lossy()
                .into_owned(),
        ]);
    } else {
        args.extend(
            [
                "/usr/bin/ffplay",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                graph.as_str(),
            ]
            .map(String::from),
        );
    }
    let compositor = std::env::var_os("MYGS_TEST_GAMESCOPE_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("gamescope"));
    let mut compositor_config = cfg.clone();
    compositor_config.fps = std::env::var("MYGS_PROBE_COMPOSITOR_FPS")
        .ok()
        .map(|v| v.parse())
        .transpose()?
        .unwrap_or(cfg.fps);
    let mut game = spawn_gamescope_on_graph(
        &compositor,
        "/usr/bin/env",
        &args,
        &compositor_config,
        Presentation::Private,
        Some(sink.name()),
        &sink.graph()?,
    )
    .await?;
    if std::env::var("MYGS_PROBE_PRODUCER").ok().as_deref() == Some("native") {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let raw_log = std::sync::Arc::new(std::sync::Mutex::new(std::fs::File::create(
        output.join("raw-video.jsonl"),
    )?));
    let options = CaptureOptions {
        source_hdr: None,
        desktop: None,
        audio_channels: 2,
        video_do_timestamp: std::env::var("MYGS_PROBE_VIDEO_TIMESTAMP")
            .map(|v| v != "false")
            .unwrap_or(false),
        audio_do_timestamp: std::env::var("MYGS_PROBE_AUDIO_TIMESTAMP")
            .map(|v| v == "true")
            .unwrap_or(false),
        allow_receive_clock_approximation: std::env::var("MYGS_PROBE_ALLOW_APPROXIMATE")
            .ok()
            .as_deref()
            == Some("true"),
        gpu: false,
        user_audio: false,
        va_copied: None,
        raw_video_probe: Some(std::sync::Arc::new(move |pts, mean| {
            let _ = raw_log.lock().unwrap().write_all(
                format!("{}\n", serde_json::json!({"pts_ns":pts,"mean_luma":mean})).as_bytes(),
            );
        })),
    };
    std::fs::write(output.join("options.json"),serde_json::json!({"video_do_timestamp":options.video_do_timestamp,"audio_do_timestamp":options.audio_do_timestamp,"allow_receive_clock_approximation":options.allow_receive_clock_approximation,"producer_pts_origin":game.pts_origin,"compositor_binary":compositor}).to_string())?;
    let mut capture = ClockedCapture::start_with_options(
        &game.source,
        &cfg,
        sink.server(),
        sink.name(),
        options,
    )?;

    let mut video = std::fs::File::create(output.join(if cfg.codec == VideoCodec::Hevc {
        "video.hevc"
    } else {
        "video.h264"
    }))?;
    let mut audio = std::fs::File::create(output.join("audio.pcm"))?;
    let mut metadata = std::fs::File::create(output.join("packets.jsonl"))?;
    let began = Instant::now();
    let mut count = [0u64; 2];
    let mut size = [0u64; 2];
    let result:Result<()>=async{while began.elapsed()<Duration::from_secs(7){let packet=tokio::time::timeout(Duration::from_secs(3),capture.recv()).await??.context("capture ended")?;let index=usize::from(packet.kind==CaptureKind::Audio);count[index]+=1;size[index]+=packet.payload.len()as u64;
        metadata.write_all(format!("{}\n",serde_json::json!({"kind":if index==0{"video"}else{"audio"},"pts_ns":packet.pts_ns,"bytes":packet.payload.len(),"received_ns":began.elapsed().as_nanos(),"receiver_monotonic_ns":parent_clock.time().nseconds()})).as_bytes())?;
        if index==0{video.write_all(&packet.payload)?;}else{audio.write_all(&packet.payload)?;}}
        ensure!(count[0]>50&&count[1]>500,"too few capture packets");Ok(())}.await;
    std::fs::write(output.join("clock.json"),serde_json::json!({"pipeline_base_ns":capture.clock_base_time_ns(),"gst_system_ns":parent_clock.time().nseconds()}).to_string())?;
    capture.stop()?;
    game.process.shutdown().await?;
    drop(sink);
    result?;
    println!(
        "{}",
        serde_json::json!({"video_packets":count[0],"audio_packets":count[1],"video_bytes":size[0],"audio_bytes":size[1]})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_clock_is_available_without_capture_initialization() {
        let clock = parent_clock().unwrap();
        assert!(clock.time().nseconds() > 0);
    }
}
