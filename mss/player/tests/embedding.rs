use anyhow::{Context, Result, ensure};
use mss_media::{Encoder, Presentation, VideoCodec, VideoConfig};
use mss_player::{LatencyProfile, LivePlayer};
use std::time::{Duration, Instant};

#[test]
#[ignore = "child probe runs only inside the owned compositor"]
fn embedded_child_probe() {
    let Ok(output) = std::env::var("MYGS_PLAYER_EMBED_OUT") else {
        return;
    };
    use std::os::fd::AsRawFd;
    let log =
        std::fs::File::create(std::path::Path::new(&output).with_extension("stderr.log")).unwrap();
    // SAFETY: isolated child-test process only; no application/device descriptor is replaced.
    unsafe {
        libc::dup2(log.as_raw_fd(), libc::STDERR_FILENO);
    }
    let result = (|| -> Result<serde_json::Value> {
        let encoded = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x64:rate=30",
                "-frames:v",
                "1",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-f",
                "h264",
                "pipe:1",
            ])
            .output()?;
        ensure!(encoded.status.success(), "fixture encode failed");
        let mut window = mss_window::Window::new("MyGS owned surface fixture", 320, 180)?;
        let lease = window.surface_lease()?;
        let backend = lease.backend();
        let mut player =
            LivePlayer::start_with_window(VideoCodec::H264, lease, LatencyProfile::Low, 2)?;
        player.resize(320, 180)?;
        let input = player.input();
        // Only the newest decoded frame is shown, so the frames arrive one at a time.
        let mut pts = 0;
        let mut push = || {
            pts += 33_333_333;
            input.push_video(encoded.stdout.clone(), pts)
        };
        let until = Instant::now() + Duration::from_secs(4);
        while Instant::now() < until && player.rendered_video_frames() < 5 {
            let _ = window.poll()?;
            push()?;
            player.present_pending()?;
            std::thread::sleep(Duration::from_millis(33));
        }
        let before = player.rendered_video_frames();
        ensure!(before >= 5, "video did not render before lease test");
        drop(window);
        while Instant::now() < until && player.rendered_video_frames() < 15 {
            push()?;
            player.present_pending()?;
            std::thread::sleep(Duration::from_millis(33));
        }
        let after = player.rendered_video_frames();
        ensure!(after >= 15, "surface lease did not retain rendering");
        let value = serde_json::json!({"ok":true,"backend":format!("{backend:?}"),"rendered_before_owner_drop":before,"rendered_after_owner_drop":after});
        std::fs::write(&output, serde_json::to_vec(&value)?)?;
        // Parent independently captures the owned compositor's pixels while the lease
        // keeps the child surface alive. No physical audio sink is opened.
        let visible_until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < visible_until {
            player.resize(320, 180)?;
            std::thread::sleep(Duration::from_millis(30));
        }
        player.stop()?;
        Ok(value)
    })();
    if let Err(error) = &result {
        let _ = std::fs::write(
            &output,
            serde_json::json!({"ok":false,"error":format!("{error:#}")}).to_string(),
        );
    }
    result.unwrap();
}

#[tokio::test]
#[ignore = "real nested Wayland compositor and GPU fixture"]
async fn embedded_wayland_surface_renders_pixels_and_keeps_window_lease() -> Result<()> {
    run_embedding("wayland").await
}
#[tokio::test]
#[ignore = "real nested Xwayland compositor and GPU fixture"]
async fn embedded_x11_surface_renders_pixels_and_keeps_window_lease() -> Result<()> {
    run_embedding("x11").await
}
async fn run_embedding(driver: &str) -> Result<()> {
    use tokio::io::AsyncReadExt;
    let dir = tempfile::tempdir()?;
    let report = dir.path().join("report.json");
    let exe = std::env::current_exe()?;
    let args = vec![
        format!("SDL_VIDEODRIVER={driver}"),
        "SDL_AUDIO_DRIVER=dummy".into(),
        format!("MYGS_PLAYER_EMBED_OUT={}", report.display()),
        "GST_DEBUG=waylandsink:6,wldisplay:6,wlwindow:6".into(),
        exe.to_string_lossy().into_owned(),
        "--exact".into(),
        "embedded_child_probe".into(),
        "--ignored".into(),
        "--nocapture".into(),
    ];
    let config = VideoConfig {
        width: 320,
        height: 180,
        fps: 30,
        bitrate_kbps: 1500,
        encoder: Encoder::Nvenc,
        ..Default::default()
    };
    let mut compositor =
        mss_media::spawn_gamescope("/usr/bin/env", &args, &config, Presentation::Private, None)
            .await?;
    let result = async {
        let deadline = Instant::now() + Duration::from_secs(7);
        while !report.exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        ensure!(report.exists(), "embedded child did not report");
        let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&report)?)?;
        if value["ok"].as_bool() != Some(true) {
            let text =
                std::fs::read_to_string(report.with_extension("stderr.log")).unwrap_or_default();
            for line in text
                .lines()
                .filter(|l| {
                    l.contains("WARN")
                        || l.contains("error:")
                        || l.contains("failed")
                        || l.contains("panicked")
                })
                .take(20)
            {
                eprintln!("{line}");
            }
        }
        ensure!(
            value["ok"].as_bool() == Some(true),
            "embedded child failed: {value}"
        );
        let mut capture = mss_media::spawn_video(&compositor.source, &config)?;
        let source = capture.take_stdout().context("capture stdout")?;
        let mut data = Vec::new();
        let _ = tokio::time::timeout(
            Duration::from_millis(600),
            source.take(1024 * 1024).read_to_end(&mut data),
        )
        .await;
        capture.shutdown().await?;
        ensure!(data.len() > 1000, "owned surface produced no capture");
        use tokio::io::AsyncWriteExt;
        let mut decoder = tokio::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                "pipe:0",
                "-vf",
                "scale=32:18",
                "-frames:v",
                "1",
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        decoder
            .stdin
            .take()
            .context("decoder input")?
            .write_all(&data)
            .await?;
        let image =
            tokio::time::timeout(Duration::from_secs(3), decoder.wait_with_output()).await??;
        ensure!(
            image.status.success(),
            "independent decode failed: {}",
            String::from_utf8_lossy(&image.stderr)
        );
        let colors: std::collections::BTreeSet<_> = image.stdout.iter().copied().collect();
        ensure!(
            image.stdout.len() == 32 * 18 * 3 && colors.len() > 32,
            "embedded surface was blank/unmapped: {} bytes, {} channel values",
            image.stdout.len(),
            colors.len()
        );
        println!(
            "{value}, independently decoded {} color values",
            colors.len()
        );
        Ok::<(), anyhow::Error>(())
    }
    .await;
    let _ = compositor.process.shutdown().await;
    result
}
