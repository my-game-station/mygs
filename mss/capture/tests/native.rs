use mss_capture::*;
use mss_media::*;
use std::time::Duration;
fn config() -> VideoConfig {
    VideoConfig {
        width: 160,
        height: 96,
        fps: 30,
        bitrate_kbps: 800,
        encoder: Encoder::Software,
        container: VideoContainer::AnnexB,
        ..Default::default()
    }
}
#[tokio::test]
#[ignore = "requires native GStreamer/PipeWire private audio; no system audio output"]
async fn source_pts_are_common_bounded_and_stop_closes_receiver() {
    let sink =
        PrivateAudioSink::create(&format!("mygs_native_capture_{}", std::process::id())).unwrap();
    let mut capture = ClockedCapture::start(
        &VideoSource::TestPattern,
        &config(),
        sink.server(),
        sink.name(),
    )
    .unwrap();
    let mut got = [false; 2];
    tokio::time::timeout(Duration::from_secs(3), async {
        while !got.iter().all(|v| *v) {
            let p = capture.recv().await.unwrap().unwrap();
            assert!(p.pts_ns < 3_000_000_000);
            if p.kind == CaptureKind::Audio {
                assert_eq!(p.payload.len(), 960);
                got[1] = true;
            } else {
                assert!(p.payload.windows(3).any(|w| w == [0, 0, 1]));
                got[0] = true;
            }
        }
    })
    .await
    .unwrap();
    capture.stop().unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), capture.recv())
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
}
#[tokio::test]
#[ignore = "requires private PipeWire and GStreamer software encoder"]
async fn stalled_consumer_fails_closed_instead_of_growing_queue() {
    let sink =
        PrivateAudioSink::create(&format!("mygs_native_stall_{}", std::process::id())).unwrap();
    let mut capture = ClockedCapture::start(
        &VideoSource::TestPattern,
        &config(),
        sink.server(),
        sink.name(),
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let error = capture.recv().await.unwrap_err().to_string();
    assert!(error.contains("queue overflow"), "{error}");
    capture.stop().unwrap();
}

#[tokio::test]
#[ignore = "starts only owned sleep fixture in stock gamescope; no game or physical audio"]
async fn stock_compositor_is_rejected_before_first_common_clock_packet() {
    let sink =
        PrivateAudioSink::create(&format!("mygs_unverified_{}", std::process::id())).unwrap();
    let mut game = spawn_gamescope(
        "/usr/bin/sleep",
        &["5".into()],
        &config(),
        Presentation::Private,
        None,
    )
    .await
    .unwrap();
    assert!(game.pts_origin.is_none());
    let result = ClockedCapture::start(&game.source, &config(), sink.server(), sink.name());
    let error = result
        .err()
        .expect("stock source must fail closed")
        .to_string();
    assert!(error.contains("lacks verified monotonic"), "{error}");
    game.process.shutdown().await.unwrap();
}
