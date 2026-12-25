//! Genuine QUIC control-path tests with temporary identities. No owner account or game is used.
use mss_transport::{self, ServerIdentity};
use mygs_host::{
    Action, Reply, Request, StreamGrant,
    launch_progress::{self, Phase},
};
use std::time::Duration;

fn request() -> Request {
    Request {
        version: 1,
        credential: StreamGrant {
            device: "fixture".into(),
            token: "cd".repeat(32),
        },
        action: Action::Launch {
            game: "ab".repeat(32),
            take_over: false,
            take_over_from: None,
            preparation_progress: true,
            preparation_stages: false,
            game_ready_progress: false,
            update_progress: false,
            stream_target: None,
            host_output: None,
            controller: None,
            capture: Default::default(),
            launch_action: None,
            controllers: vec![],
        },
    }
}

#[tokio::test]
async fn preparing_frames_over_quic_are_not_taken_as_the_reply() {
    let root = tempfile::tempdir().unwrap();
    let identity = ServerIdentity::load_or_create(root.path().join("identity")).unwrap();
    let server = mss_transport::bind_server("127.0.0.1:0".parse().unwrap(), &identity).unwrap();
    let listener = server.clone();
    let serving = tokio::spawn(async move {
        let peer = listener.accept().await.unwrap().await.unwrap();
        let (mut send, mut recv) = peer.accept_bi().await.unwrap();
        let incoming: Request = mss_transport::read_json(&mut recv).await.unwrap();
        assert!(matches!(
            incoming.action,
            Action::Launch {
                preparation_progress: true,
                preparation_stages: false,
                game_ready_progress: false,
                update_progress: false,
                ..
            }
        ));
        // Frames back to back: the 30 s deadline rule runs on paused time in launch_progress's tests.
        for _ in 0..7 {
            launch_progress::write(&mut send, Phase::Preparing)
                .await
                .unwrap();
        }
        launch_progress::write(&mut send, Phase::Starting)
            .await
            .unwrap();
        mss_transport::write_json(&mut send,&serde_json::json!({"ok":true,"message":"ok","games":[],"running":"fixture","session_id":null})).await.unwrap();
        send.finish().unwrap();
        let _ = send.stopped().await;
    });
    let (_endpoint, connection) =
        mss_transport::connect(server.local_addr().unwrap(), identity.certificate_der())
            .await
            .unwrap();
    let mut phases = Vec::new();
    let result: Reply = tokio::time::timeout(
        Duration::from_secs(42),
        launch_progress::request(&connection, &request(), |phase, _| phases.push(phase)),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(result.ok);
    assert_eq!(result.running.as_deref(), Some("fixture"));
    assert_eq!(phases.last(), Some(&Phase::Starting));
    assert_eq!(
        phases
            .iter()
            .filter(|phase| **phase == Phase::Preparing)
            .count(),
        7
    );
    serving.await.unwrap();
}

#[tokio::test]
async fn cancelled_preparation_closes_the_requester_before_game_start() {
    let root = tempfile::tempdir().unwrap();
    let identity = ServerIdentity::load_or_create(root.path().join("identity")).unwrap();
    let server = mss_transport::bind_server("127.0.0.1:0".parse().unwrap(), &identity).unwrap();
    let listener = server.clone();
    let serving = tokio::spawn(async move {
        let peer = listener.accept().await.unwrap().await.unwrap();
        let (mut send, mut recv) = peer.accept_bi().await.unwrap();
        let _: Request = mss_transport::read_json(&mut recv).await.unwrap();
        launch_progress::write(&mut send, Phase::Preparing)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), peer.closed())
            .await
            .unwrap();
        // No Starting or accepted reply is emitted after the requester leaves.
    });
    let (_endpoint, connection) =
        mss_transport::connect(server.local_addr().unwrap(), identity.certificate_der())
            .await
            .unwrap();
    let cancel = connection.clone();
    assert!(
        launch_progress::request(&connection, &request(), move |phase, _| {
            assert_eq!(phase, Phase::Preparing);
            cancel.close(0u32.into(), b"cancelled by owner");
        })
        .await
        .is_err()
    );
    serving.await.unwrap();
}

/// A v2 host's frames reach the requester whole: stages, the stage and the note.
#[tokio::test]
async fn stage_frames_cross_the_wire_with_their_stage_and_note() {
    let root = tempfile::tempdir().unwrap();
    let identity = ServerIdentity::load_or_create(root.path().join("identity")).unwrap();
    let server = mss_transport::bind_server("127.0.0.1:0".parse().unwrap(), &identity).unwrap();
    let listener = server.clone();
    let serving = tokio::spawn(async move {
        let peer = listener.accept().await.unwrap().await.unwrap();
        let (mut send, mut recv) = peer.accept_bi().await.unwrap();
        let _: Request = mss_transport::read_json(&mut recv).await.unwrap();
        let mut reporter =
            launch_progress::Reporter::new(true, vec!["checking", "starting_game", "playing"]);
        reporter.write(&mut send, Phase::Preparing).await.unwrap();
        // The stage this process announces again is a repeat on the next frame.
        mygs_library::log::launch_stage("checking");
        reporter.changed().await;
        reporter.write(&mut send, Phase::Preparing).await.unwrap();
        reporter.write(&mut send, Phase::Starting).await.unwrap();
        mss_transport::write_json(&mut send,&serde_json::json!({"ok":true,"message":"ok","games":[],"running":"fixture","session_id":null})).await.unwrap();
        send.finish().unwrap();
        let _ = send.stopped().await;
    });
    let (_endpoint, connection) =
        mss_transport::connect(server.local_addr().unwrap(), identity.certificate_der())
            .await
            .unwrap();
    let mut frames = Vec::new();
    let result: Reply = launch_progress::request(&connection, &request(), |_, frame| {
        frames.push(serde_json::json!(frame.unwrap()))
    })
    .await
    .unwrap();
    assert!(result.ok);
    let frame = |phase: &str, stage: &str, note: serde_json::Value| {
        serde_json::json!({"mygs_launch_progress":2,"phase":phase,
            "stages":["checking","starting_game","playing"],"stage":stage,"note":note})
    };
    assert_eq!(
        frames,
        [
            frame("preparing", "checking", serde_json::Value::Null),
            frame("preparing", "checking", "repeat".into()),
            frame("starting", "starting_game", serde_json::Value::Null),
        ]
    );
    serving.await.unwrap();
}

/// A launch that prepares nothing still tells a v2 requester that the game starts, and may
/// say so again (the step turned slow) without the requester refusing it.
#[tokio::test]
async fn startup_is_said_on_every_v2_launch_and_may_be_said_again() {
    let root = tempfile::tempdir().unwrap();
    let identity = ServerIdentity::load_or_create(root.path().join("identity")).unwrap();
    let server = mss_transport::bind_server("127.0.0.1:0".parse().unwrap(), &identity).unwrap();
    let listener = server.clone();
    let serving = tokio::spawn(async move {
        let peer = listener.accept().await.unwrap().await.unwrap();
        let (mut send, mut recv) = peer.accept_bi().await.unwrap();
        let _: Request = mss_transport::read_json(&mut recv).await.unwrap();
        let mut reporter =
            launch_progress::Reporter::new(true, vec!["checking", "starting_game", "playing"]);
        reporter.starting(&mut send).await.unwrap();
        reporter.starting(&mut send).await.unwrap();
        reporter.write(&mut send, Phase::Starting).await.unwrap();
        mss_transport::write_json(&mut send,&serde_json::json!({"ok":true,"message":"ok","games":[],"running":"fixture","session_id":null})).await.unwrap();
        send.finish().unwrap();
        let _ = send.stopped().await;
    });
    let (_endpoint, connection) =
        mss_transport::connect(server.local_addr().unwrap(), identity.certificate_der())
            .await
            .unwrap();
    let mut frames = Vec::new();
    let result: Reply = launch_progress::request(&connection, &request(), |phase, frame| {
        frames.push((phase, frame.unwrap().stage.clone()))
    })
    .await
    .unwrap();
    assert!(result.ok);
    assert_eq!(
        frames,
        [
            (Phase::Preparing, "checking".to_owned()),
            (Phase::Starting, "starting_game".to_owned()),
            (Phase::Starting, "starting_game".to_owned()),
        ]
    );
    serving.await.unwrap();
}
