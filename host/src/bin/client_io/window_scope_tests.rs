//! Synthetic input only: two owned headless compositors, pinned loopback QUIC.
use super::super::*;
#[test]
#[ignore = "child fixture runs only inside its owned compositor"]
fn scoped_window_child() {
    let Ok(directory) = std::env::var("MYGS_SCOPED_WINDOW_FIXTURE") else {
        return;
    };
    let directory = PathBuf::from(directory);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime
        .block_on(async {
            let config: serde_json::Value =
                serde_json::from_slice(&std::fs::read(directory.join("peer.json"))?)?;
            let certificate = std::fs::read(directory.join("host.der"))?;
            let (endpoint, connection) =
                connect(config["address"].as_str().unwrap().parse()?, &certificate).await?;
            let session = config["session"].as_str().unwrap();
            let mut window =
                mss_window::Window::new("MyGS isolated client input fixture", 640, 360)?;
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
            let mut player = mss_player::LivePlayer::start_with_window(
                mss_media::VideoCodec::H264,
                window.surface_lease()?,
                mss_player::LatencyProfile::Low,
                2,
            )?;
            let video = player.input();
            let context = sdl3::init().map_err(anyhow::Error::msg)?;
            let queue = context.event().map_err(anyhow::Error::msg)?;
            let mut next_frame=0u64;
            let mut last_frame=Instant::now();
            let mut activated = false;
            let mut lost = false;
            let mut sequence = 0;
            let until = Instant::now() + Duration::from_secs(7);
            while Instant::now() < until && !directory.join("finish").exists() {
                if !lost && directory.join("lose-focus").exists() {
                    queue.push_event(sdl3::event::Event::Window {
                        timestamp: 0,
                        window_id: window.id(),
                        win_event: sdl3::event::WindowEvent::FocusLost,
                    })?;
                    lost = true;
                }
                for event in window.poll()? {
                    if let mss_window::WindowEvent::Snapshot(snapshot) = event {
                        let state = super::input_scope::scoped_input(
                            &[],
                            &snapshot,
                            window.is_focused(),
                            false,
                        )?;
                        send_input(&connection, session, sequence, state)?;
                        sequence += 1;
                    }
                }
                if last_frame.elapsed()>=Duration::from_millis(33) {
                    video.push_video(encoded.stdout.clone(),next_frame*33_333_333)?;
                    next_frame+=1;last_frame=Instant::now();
                }
                player.present_pending()?;
                std::fs::write(
                    directory.join("child-state"),
                    format!(
                        "focused={} captured={} rendered={}",
                        window.is_focused(),
                        window.is_captured(),
                        player.rendered_video_frames()
                    ),
                )?;
                if window.is_focused() && player.rendered_video_frames() >= 2 && !activated {
                    window.capture_input()?;
                    activated = true;
                    std::fs::write(directory.join("ready"),serde_json::to_vec(&serde_json::json!({"focused":window.is_focused(),"captured":window.is_captured(),"presented":player.rendered_video_frames()}))?)?;
                }
                if lost && !window.is_focused() {
                    std::fs::write(directory.join("lost"), b"neutral")?;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            player.stop()?;
            connection.close(0u32.into(), b"fixture complete");
            endpoint.wait_idle().await;
            Ok::<(), anyhow::Error>(())
        })
        .map_err(|error| {
            let _ = std::fs::write(directory.join("child-error"), format!("{error:#}"));
            error
        })
        .unwrap();
}
#[tokio::test]
#[ignore = "real EIS and SDL events in two owned private compositors; no physical devices"]
async fn eis_sdl_client_quic_host_scope_and_focus_neutralization() -> Result<()> {
    run_scope("x11").await
}
#[tokio::test]
#[ignore = "real Wayland EIS and SDL events in two owned compositors; no physical devices"]
async fn eis_wayland_sdl_client_quic_host_scope_and_focus_neutralization() -> Result<()> {
    run_scope("wayland").await
}
async fn run_scope(driver: &str) -> Result<()> {
    use mss_media::{Presentation, VideoConfig, spawn_gamescope};
    let directory = tempfile::tempdir()?;
    let path = directory.path();
    let recorder = path.join("event-recorder");
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../input/myinput/tests/fixtures/event-recorder.c");
    let flags = std::process::Command::new("pkg-config")
        .args(["--cflags", "--libs", "sdl3"])
        .output()?;
    ensure!(flags.status.success(), "SDL3 development files missing");
    let status = std::process::Command::new("cc")
        .arg(source)
        .arg("-o")
        .arg(&recorder)
        .args(String::from_utf8(flags.stdout)?.split_whitespace())
        .status()?;
    ensure!(status.success(), "compile isolated recipient");
    let target_log = path.join("target.log");
    let config = VideoConfig {
        width: 640,
        height: 360,
        fps: 30,
        ..Default::default()
    };
    let mut target = spawn_gamescope(
        "/usr/bin/env",
        &[
            "SDL_VIDEODRIVER=wayland".into(),
            recorder.display().to_string(),
            target_log.display().to_string(),
        ],
        &config,
        Presentation::Private,
        None,
    )
    .await?;
    let identity = ServerIdentity::load_or_create(path.join("identity"))?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    std::fs::write(path.join("host.der"), identity.certificate_der())?;
    let session = mygs_host::random_token()?;
    std::fs::write(
        path.join("peer.json"),
        serde_json::to_vec(
            &serde_json::json!({"address":server.local_addr()?.to_string(),"session":session}),
        )?,
    )?;
    let executable = std::env::current_exe()?;
    let args = vec![
        format!("SDL_VIDEODRIVER={driver}"),
        "SDL_AUDIO_DRIVER=dummy".into(),
        format!("MYGS_SCOPED_WINDOW_FIXTURE={}", path.display()),
        executable.display().to_string(),
        "--exact".into(),
        "client_io::window_scope_tests::scoped_window_child".into(),
        "--ignored".into(),
        "--nocapture".into(),
    ];
    let mut outer =
        spawn_gamescope("/usr/bin/env", &args, &config, Presentation::Private, None).await?;
    let target_socket = target.eis_socket.clone();
    let (cancel, mut cancelled) = tokio::sync::watch::channel(false);
    let receiving = tokio::spawn(async move {
        let connection = server
            .accept()
            .await
            .context("fixture no connection")?
            .await?;
        let mut input = myinput::IsolatedInput::connect(&target_socket).await?;
        let mut tracker = myinput::InputTracker::new(session);
        let mut reassembler = Reassembler::default();
        loop {
            tokio::select! {
                _=cancelled.changed()=>break,
                packet=connection.read_datagram()=>{
                    let packet=packet?;
                    if let Some(frame)=reassembler.push(&packet,Instant::now())? {
                        let envelope:InputEnvelope=serde_json::from_slice(&frame.payload)?;
                        let state=tracker.accept(envelope,Instant::now())?;input.apply(&state)?;
                    }
                }
            }
        }
        input.release()?;
        connection.close(0u32.into(), b"fixture done");
        server.close(0u32.into(), b"fixture done");
        Ok::<(), anyhow::Error>(())
    });
    let result = async {
        let mut source = myinput::IsolatedInput::connect(&outer.eis_socket).await?;
        // The test's activation click targets only the owned compositor. Some
        // Wayland compositors grant keyboard focus on pointer activation.
        tokio::time::sleep(Duration::from_millis(300)).await;
        source.apply(&InputState {
            mouse_buttons: 1,
            ..Default::default()
        })?;
        tokio::time::sleep(Duration::from_millis(30)).await;
        source.release()?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !path.join("ready").exists()
                || !std::fs::read_to_string(&target_log)
                    .unwrap_or_default()
                    .contains("ready")
            {
                source.pump()?;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<(), anyhow::Error>(())
        })
        .await
        .with_context(|| {
            format!(
                "owned SDL client did not acquire focus: {} {}",
                std::fs::read_to_string(path.join("child-error")).unwrap_or_default(),
                std::fs::read_to_string(path.join("child-state")).unwrap_or_default()
            )
        })??;
        let ready: serde_json::Value = serde_json::from_slice(&std::fs::read(path.join("ready"))?)?;
        ensure!(
            ready["focused"] == true
                && ready["captured"] == true
                && ready["presented"].as_u64().unwrap_or(0) >= 2,
            "SDL did not present and acquire real focus/capture: {ready}"
        );
        // Independently encode/decode the owned compositor's visible pixels.
        use tokio::io::AsyncReadExt;
        let mut capture = mss_media::spawn_video(&outer.source, &config)?;
        let captured = capture
            .take_stdout()
            .context("owned pixel capture stdout")?;
        let mut bytes = vec![];
        let _ = tokio::time::timeout(
            Duration::from_millis(650),
            captured.take(1024 * 1024).read_to_end(&mut bytes),
        )
        .await;
        capture.shutdown().await?;
        ensure!(
            bytes.len() > 1000,
            "owned SDL compositor did not produce independent pixel capture"
        );
        let mut decoder = tokio::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                "pipe:0",
                "-frames:v",
                "1",
                "-vf",
                "scale=64:64",
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut input = decoder.stdin.take().context("pixel decoder stdin")?;
        let writing = tokio::spawn(async move {
            input.write_all(&bytes).await?;
            input.shutdown().await
        });
        let pixels =
            tokio::time::timeout(Duration::from_secs(3), decoder.wait_with_output()).await??;
        writing.await??;
        ensure!(
            pixels.status.success() && pixels.stdout.len() == 64 * 64 * 3,
            "independent pixel decode failed"
        );
        let unique = pixels
            .stdout
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>()
            .len();
        ensure!(unique > 10, "owned SDL player produced blank pixels");
        eprintln!("SDL {driver} real state={ready}; independently decoded pixel values={unique}");
        for _ in 0..10 {
            source.pump()?;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        source.apply(&InputState {
            keyboard_keys: vec![30],
            mouse_delta: [5, 3],
            ..Default::default()
        })?;
        tokio::time::sleep(Duration::from_millis(150)).await;
        std::fs::write(
            path.join("lose-focus"),
            b"synthetic own-window focus transition",
        )?;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !path.join("lost").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        source.release()?;
        source.apply(&InputState {
            keyboard_keys: vec![48],
            mouse_delta: [9, 7],
            ..Default::default()
        })?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        source.release()?;
        let received = std::fs::read_to_string(&target_log)?;
        eprintln!("isolated host recipient: {received}");
        ensure!(
            received.contains("key 768 4"),
            "source A did not traverse EIS→SDL→client→QUIC→host EIS"
        );
        ensure!(
            received.contains("key 769 4"),
            "focus loss did not release held A"
        );
        ensure!(
            !received.contains("key 768 5"),
            "unfocused B escaped the scoped client"
        );
        ensure!(received.contains("mouse "), "scoped mouse did not arrive");
        std::fs::write(path.join("finish"), b"done")?;
        Ok::<(), anyhow::Error>(())
    }
    .await;
    let _ = cancel.send(true);
    receiving.abort();
    let _ = receiving.await;
    let outer_cleanup = outer.process.shutdown().await;
    let target_cleanup = target.process.shutdown().await;
    result?;
    outer_cleanup?;
    target_cleanup?;
    Ok(())
}
