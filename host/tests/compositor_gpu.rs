//! Gamescope GPU capture through the host launch path: a small Vulkan program runs
//! in the private gamescope (rendered on the NVIDIA GPU) and its dma-buf frames are
//! encoded by NVENC without a system-memory copy.
//! `MYGS_TEST_GAMESCOPE_BINARY=<gamescope-mygs> cargo test -p mygs-host --test compositor_gpu -- --ignored --nocapture`
use std::time::Duration;

#[tokio::test]
#[ignore = "needs an NVIDIA GPU with CUDA/NVENC, gamescope and vkcube"]
async fn compositor_gpu_launch_streams_encoded_frames() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let game = mss_session::Game {
        process_visibility: mss_session::ProcessVisibility::Private,
        id: "vkcube".into(),
        name: "vkcube".into(),
        executable: "/usr/bin/vkcube".into(),
        args: ["--c", "100000"].map(String::from).to_vec(),
        cwd: Some(dir.path().into()),
        env: Default::default(),
    };
    let mut config = mygs_host::HostConfig::default();
    if let Some(binary) = std::env::var_os("MYGS_TEST_GAMESCOPE_BINARY") {
        config.compositor_binary = binary.into();
    }
    let mut running =
        mygs_host::runtime::RunningGame::launch_with_guard(&game, &config, None, None, true)
            .await?;
    assert!(
        running.isolated_input.is_some(),
        "keyboard/mouse/touch go through the compositor"
    );
    let mut video = config.video.clone();
    video.encoder = mss_media::Encoder::Nvenc;
    let mut capture = mss_capture::ClockedCapture::start_with_options(
        &running.compositor.source,
        &video,
        running.sink.server(),
        running.sink.name(),
        mss_capture::CaptureOptions {
            gpu: true,
            ..Default::default()
        },
    )?;
    let (mut frames, mut bytes, mut last) = (0u64, 0usize, None);
    tokio::time::timeout(Duration::from_secs(20), async {
        while frames < 120 {
            let packet = capture.recv().await?.expect("capture ended");
            if packet.kind == mss_capture::CaptureKind::Video {
                assert!(
                    last.is_none_or(|old| packet.pts_ns > old),
                    "video PTS must increase"
                );
                last = Some(packet.pts_ns);
                frames += 1;
                bytes += packet.payload.len();
            }
            running.tick()?;
        }
        anyhow::Ok(())
    })
    .await??;
    capture.stop()?;
    running.close().await?;
    // A blank frame encodes to a few dozen bytes; vkcube's spinning cube does not.
    assert!(
        bytes / frames as usize > 1000,
        "frames look blank ({} bytes avg)",
        bytes / frames as usize
    );
    Ok(())
}
