//! Exercise the paired QUIC refusal boundary before any game, capture plugin,
//! controller or display is opened. The receiver's own line is covered in the bridge.
#[path = "support/pinned_host.rs"]
mod pinned_host;
use anyhow::Result;
use mss_transport::{QualityRefusal, ServerIdentity, connect_as, request};
use mygs_host::{
    Action, CaptureMethod, HostConfig, Reply, Request, StreamGrant, StreamTarget,
    quality::VideoOffer,
};
use pinned_host::*;
use std::{process::Stdio, time::Duration};

#[tokio::test]
async fn quality_refusal_reaches_the_paired_launch_reply() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let address = std::net::UdpSocket::bind("127.0.0.1:0")?.local_addr()?;
    let credential = StreamGrant {
        device: "test-receiver".into(),
        token: mygs_host::random_token()?,
    };
    let mut config = HostConfig {
        bind: address,
        encoder_probe: false,
        ..Default::default()
    };
    config.games.push(mss_session::Game {
        id: "test-game".into(),
        name: "Test game".into(),
        executable: "/bin/false".into(),
        args: vec![],
        cwd: None,
        env: Default::default(),
        process_visibility: Default::default(),
    });
    mygs_host::private_file::initialize_profile(dir.path(), config)?;
    // This device's own key is always authorized (the worker shares the identity file).
    let identity = ServerIdentity::load_or_create(dir.path().join("identity"))?;
    let credential_file = dir.path().join("receiver.json");
    std::fs::write(&credential_file, serde_json::to_vec(&credential)?)?;
    let mut host = mygs_host_async()
        .arg("worker")
        .arg(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let cert = dir.path().join("host.der");
    let bytes = std::fs::read(&cert)?;
    let (_endpoint, peer) = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Ok(Ok(connection)) = tokio::time::timeout(
                Duration::from_millis(300),
                connect_as(address, &bytes, &identity),
            )
            .await
            {
                break connection;
            }
        }
    })
    .await?;
    let reply: Reply = request(
        &peer,
        &Request {
            version: 1,
            credential,
            action: Action::Launch {
                game: "test-game".into(),
                capture: CaptureMethod::Streamscope,
                controller: None,
                controllers: vec![],
                host_output: None,
                launch_action: None,
                take_over: false,
                take_over_from: None,
                preparation_progress: false,
                preparation_stages: false,
                game_ready_progress: false,
                update_progress: false,
                stream_target: Some(StreamTarget {
                    width: 640,
                    height: 360,
                    fps: 30,
                    aspect: None,
                    fullscreen: None,
                    hide_cursor: None,
                    refresh_rate: None,
                    vrr: None,
                    follow_game: false,
                    screen: None,
                    // Nothing this receiver can decode: HDR alone is never a refusal.
                    quality: Some(VideoOffer::from_codecs(&[], true)),
                }),
            },
        },
    )
    .await?;
    let capture = QualityRefusal::StreamEncoderUnavailable;
    assert!(!reply.ok && reply.running.is_none());
    assert_eq!(reply.error, Some(capture.wire()));
    assert_eq!(reply.message, capture.message());
    host.kill().await?;
    Ok(())
}
