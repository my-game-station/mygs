use mygs_host::{Action, HostConfig, StreamTarget};

#[test]
fn selected_target_changes_only_launch_clone() {
    let stored = HostConfig::default();
    let original = serde_json::to_value(&stored).unwrap();
    let target = StreamTarget {
        quality: None,
        aspect: None,
        fullscreen: None,
        hide_cursor: None,
        refresh_rate: None,
        vrr: None,
        follow_game: false,
        screen: None,
        width: 2560,
        height: 1440,
        fps: 120,
    };
    let session = target.session_config(&stored).unwrap();
    assert_eq!(
        (session.video.width, session.video.height, session.video.fps),
        (2560, 1440, 120)
    );
    assert_eq!(serde_json::to_value(&stored).unwrap(), original);
}

#[test]
fn legacy_launch_omits_target_and_new_launch_round_trips() {
    let old: Action =
        serde_json::from_value(serde_json::json!({"type":"launch","game":"fixture"})).unwrap();
    assert!(
        serde_json::to_value(old)
            .unwrap()
            .get("stream_target")
            .is_none()
    );
    let wire = serde_json::json!({"type":"launch","game":"fixture","stream_target":{"width":1920,"height":1080,"fps":120}});
    let new: Action = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(new).unwrap()["stream_target"],
        wire["stream_target"]
    );
}

#[test]
fn target_rejects_invalid_or_odd_dimensions_and_frame_rate() {
    for (width, height, fps) in [
        (63, 1080, 60),
        (8194, 1080, 60),
        (1921, 1080, 60),
        (1920, 1081, 60),
        (1920, 1080, 0),
        (1920, 1080, 29),
        (1920, 1080, 361),
    ] {
        assert!(
            StreamTarget {
                quality: None,
                aspect: None,
                fullscreen: None,
                hide_cursor: None,
                refresh_rate: None,
                vrr: None,
                follow_game: false,
                screen: None,
                width,
                height,
                fps
            }
            .session_config(&HostConfig::default())
            .is_err()
        );
    }
}

#[test]
fn fps_range_matches_complete_session_config() {
    for fps in [30, 60, 120, 240] {
        let target = StreamTarget {
            quality: None,
            aspect: None,
            fullscreen: None,
            hide_cursor: None,
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
            width: 1920,
            height: 1080,
            fps,
        };
        target.validate().unwrap();
        let session = target.session_config(&HostConfig::default()).unwrap();
        assert_eq!(session.video.fps, fps);
    }
    for fps in [0, 1, 29, 241, 360, 361] {
        let target = StreamTarget {
            quality: None,
            aspect: None,
            fullscreen: None,
            hide_cursor: None,
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
            width: 1920,
            height: 1080,
            fps,
        };
        assert!(target.validate().is_err(), "accepted {fps} FPS");
        assert!(target.session_config(&HostConfig::default()).is_err());
    }
}

#[test]
fn attachment_cannot_change_the_launched_target() {
    let target = StreamTarget {
        quality: None,
        aspect: None,
        fullscreen: None,
        hide_cursor: None,
        refresh_rate: None,
        vrr: None,
        follow_game: false,
        screen: None,
        width: 1920,
        height: 1080,
        fps: 120,
    };
    let mut caps = mygs_host::ClientCapabilities {
        max_width: 1920,
        max_height: 1080,
        max_fps: 120,
        target_resolution: true,
        ..Default::default()
    };
    assert!(target.check_capabilities(&caps).is_ok());
    caps.max_fps = 60;
    assert_eq!(
        target
            .check_capabilities(&caps)
            .unwrap_err()
            .downcast_ref::<mss_transport::QualityRefusal>(),
        Some(&mss_transport::QualityRefusal::StreamResumeMismatch)
    );
    caps.max_fps = 144;
    assert!(target.check_capabilities(&caps).is_err());
    caps.target_resolution = false;
    assert!(target.check_capabilities(&caps).is_ok());
    let session = target.session_config(&HostConfig::default()).unwrap();
    let video = mygs_host::negotiate_video(&session.video, &caps).unwrap();
    assert_eq!((video.width, video.height, video.fps), (1920, 1080, 120));
}

#[test]
fn host_output_changes_only_session_and_retains_explicit_audio_sink() {
    use mygs_host::HostOutput;
    let stored = HostConfig {
        local_audio_sink: Some("physical-output".into()),
        ..Default::default()
    };
    let before = serde_json::to_value(&stored).unwrap();
    let enabled = HostOutput {
        show_local: true,
        local_audio: true,
        audio_channels: None,
    }
    .session_config(&stored);
    assert!(matches!(
        enabled.presentation,
        mss_media::Presentation::Mirrored
    ));
    assert_eq!(enabled.local_audio_sink.as_deref(), Some("physical-output"));
    let disabled = HostOutput {
        show_local: false,
        local_audio: false,
        audio_channels: None,
    }
    .session_config(&stored);
    assert!(matches!(
        disabled.presentation,
        mss_media::Presentation::Private
    ));
    assert!(disabled.local_audio_sink.is_none());
    assert_eq!(serde_json::to_value(&stored).unwrap(), before);
    let default_sink = HostOutput {
        show_local: false,
        local_audio: true,
        audio_channels: None,
    }
    .session_config(&HostConfig::default());
    assert_eq!(
        default_sink.local_audio_sink.as_deref(),
        Some("@DEFAULT_SINK@")
    );
}

#[test]
fn host_output_wire_is_optional_and_round_trips() {
    let legacy: Action =
        serde_json::from_value(serde_json::json!({"type":"launch","game":"fixture"})).unwrap();
    assert!(
        serde_json::to_value(legacy)
            .unwrap()
            .get("host_output")
            .is_none()
    );
    let wire = serde_json::json!({"type":"launch","game":"fixture","host_output":{"show_local":true,"local_audio":false}});
    let action: Action = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(action).unwrap()["host_output"],
        wire["host_output"]
    );
}

#[test]
fn aspect_is_optional_and_only_accepts_supported_wire_values() {
    let old: StreamTarget =
        serde_json::from_value(serde_json::json!({"width":1920,"height":1080,"fps":60})).unwrap();
    assert!(old.aspect.is_none());
    assert!(serde_json::to_value(old).unwrap().get("aspect").is_none());
    for mode in ["fit", "fill", "stretch"] {
        let wire = serde_json::json!({"width":1920,"height":1080,"fps":60,"aspect":mode});
        let target: StreamTarget = serde_json::from_value(wire.clone()).unwrap();
        target.validate().unwrap();
        assert_eq!(serde_json::to_value(target).unwrap(), wire);
    }
    for mode in [
        serde_json::json!("zoom"),
        serde_json::json!(true),
        serde_json::json!(2),
    ] {
        assert!(
            serde_json::from_value::<StreamTarget>(
                serde_json::json!({"width":1920,"height":1080,"fps":60,"aspect":mode})
            )
            .is_err()
        );
    }
}

#[test]
fn committed_live_output_is_the_target_for_later_negotiation() {
    let launch: StreamTarget = serde_json::from_value(serde_json::json!({
        "width": 1920, "height": 1080, "fps": 60, "aspect": "fit"
    }))
    .unwrap();
    let live = mss_media::VideoConfig {
        width: 1280,
        height: 720,
        fps: 30,
        ..Default::default()
    };
    let target = StreamTarget::with_live_output(Some(launch), &live);
    assert_eq!(target.aspect, launch.aspect);
    let mut caps = mygs_host::ClientCapabilities {
        max_width: 1280,
        max_height: 720,
        max_fps: 30,
        target_resolution: true,
        ..Default::default()
    };
    assert!(launch.check_capabilities(&caps).is_err());
    target.check_capabilities(&caps).unwrap();
    let negotiated = StreamTarget::negotiation_capabilities(true, &live, &caps).unwrap();
    let video = mygs_host::negotiate_video(&live, &negotiated).unwrap();
    assert_eq!((video.width, video.height, video.fps), (1280, 720, 30));

    caps.max_width -= 2;
    caps.target_resolution = false;
    assert!(target.check_capabilities(&caps).is_err());
    assert!(StreamTarget::negotiation_capabilities(true, &live, &caps).is_err());
}

#[test]
fn follow_the_game_is_sent_only_when_set() {
    let plain: StreamTarget =
        serde_json::from_value(serde_json::json!({"width":3840,"height":2160,"fps":60})).unwrap();
    assert!(!plain.follow_game);
    assert!(
        serde_json::to_value(plain)
            .unwrap()
            .get("follow_game")
            .is_none()
    );
    let follow: StreamTarget = serde_json::from_value(
        serde_json::json!({"width":3840,"height":2160,"fps":60,"follow_game":true}),
    )
    .unwrap();
    assert!(follow.follow_game);
    assert_eq!(serde_json::to_value(follow).unwrap()["follow_game"], true);
}
