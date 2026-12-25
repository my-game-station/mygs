//! Launch and stream options: targets, display, bitrate, capture and route arguments.
use super::*;

#[test]
fn playing_display_reaches_local_and_remote_launches() {
    let mut automatic = default_settings()["receiver"].clone();
    apply_current_display(&mut automatic, Some([3440, 1440]));
    let target = local_launch_request("game", &automatic).unwrap();
    assert_eq!(target["stream_target"]["width"], 3440);
    assert_eq!(target["stream_target"]["height"], 1440);
    assert_eq!(target["stream_target"]["fullscreen"], true);
    let args = receiver_args(p(), "game", false, &automatic).unwrap();
    assert!(args.windows(2).any(|args| args == ["--width", "3440"]));
    assert!(!args.contains(&"--windowed".into()));

    let mut custom = json!({"width":1280,"height":720,"windowed":true});
    apply_current_display(&mut custom, Some([3440, 1440]));
    assert_eq!(
        local_launch_request("game", &custom).unwrap()["stream_target"]["width"],
        1280
    );
    custom["currentResolution"] = json!(true);
    apply_current_display(&mut custom, Some([3440, 1440]));
    let target = local_launch_request("game", &custom).unwrap();
    assert_eq!(target["stream_target"]["width"], 3440);
    assert_eq!(target["stream_target"]["fullscreen"], false);
}

#[test]
fn follow_the_game_launches_at_this_displays_size_like_current_display() {
    for options in [
        json!({"width":1280,"height":720,"resolution":"auto"}),
        json!({"width":"auto","height":"auto"}),
        json!({"width":1280,"height":720,"resolution":"current"}),
    ] {
        assert!(asks_current_display(&options), "{options}");
        let mut options = options;
        apply_current_display(&mut options, Some([3440, 1440]));
        assert_eq!(options["width"], 3440, "{options}");
        assert_eq!(options["height"], 1440);
        assert!(options.get("resolution").is_none());
        let args = receiver_args(p(), "game", false, &options).unwrap();
        assert!(args.windows(2).any(|args| args == ["--width", "3440"]));
    }
    assert!(!asks_current_display(&json!({"width":1280,"height":720})));
}

/// Follow the game reaches the host at launch: the full screen and `--follow-game`.
#[test]
fn follow_the_game_asks_the_host_to_follow_at_the_full_screen() {
    for options in [
        json!({"width":null,"height":null,"followGame":true}),
        json!({"width":1280,"height":720,"followGame":true}),
        json!({"width":1280,"height":720,"resolution":"auto"}),
    ] {
        let mut options = options;
        assert!(asks_current_display(&options), "{options}");
        apply_current_display(&mut options, Some([3840, 2160]));
        let args = receiver_args(p(), "game", false, &options).unwrap();
        assert!(
            args.windows(2).any(|a| a == ["--width", "3840"]),
            "{args:?}"
        );
        assert!(
            args.windows(2).any(|a| a == ["--follow-game", "on"]),
            "{args:?}"
        );
    }
    for options in [
        json!({"width":1280,"height":720}),
        json!({"width":1280,"height":720,"resolution":"current"}),
    ] {
        let args = receiver_args(p(), "game", false, &options).unwrap();
        assert!(!args.contains(&"--follow-game".into()), "{args:?}");
    }
}

#[test]
fn stream_aspect_reaches_local_target_and_remote_arguments() {
    for mode in ["fit", "fill", "stretch"] {
        let options = json!({"width":1280,"height":720,"fps":60,"aspect":mode});
        assert_eq!(
            local_launch_request("game", &options).unwrap()["stream_target"]["aspect"],
            mode
        );
        assert!(
            receiver_args(p(), "game", false, &options)
                .unwrap()
                .windows(2)
                .any(|v| v == ["--aspect", mode])
        );
    }
    assert!(local_launch_request("game", &json!({"aspect":"crop"})).is_err());
    assert!(receiver_args(p(), "game", false, &json!({"aspect":"crop"})).is_err());
}
#[test]
fn dolby_audio_codec_saves_and_plays_as_opus_here() {
    let args = receiver_args(p(), "game", false, &json!({"audioCodec":"dolby"})).unwrap();
    assert!(args.windows(2).any(|v| v == ["--audio-codec", "opus"]));
    assert!(receiver_args(p(), "game", false, &json!({"audioCodec":"ac3"})).is_err());
}
#[test]
fn host_output_options_are_explicit_booleans() {
    let args = receiver_args(
        p(),
        "game",
        false,
        &json!({"showHost":true,"hostAudio":false}),
    )
    .unwrap();
    assert!(args.windows(2).any(|v| v == ["--show-host", "on"]));
    assert!(args.windows(2).any(|v| v == ["--host-audio", "off"]));
    assert!(receiver_args(p(), "game", false, &json!({"showHost":"on"})).is_err());
}
#[test]
fn swap_face_buttons_reaches_the_receiver_as_on_or_off() {
    let on = receiver_args(p(), "game", false, &json!({"swapFaceButtons":true})).unwrap();
    assert!(on.windows(2).any(|v| v == ["--swap-face-buttons", "on"]));
    let none = receiver_args(p(), "game", false, &json!({})).unwrap();
    assert!(!none.iter().any(|a| a == "--swap-face-buttons"));
    assert!(receiver_args(p(), "game", false, &json!({"swapFaceButtons":1})).is_err());
}
#[test]
fn local_launch_sends_full_screen_and_hide_cursor_only() {
    let options =
        json!({"width":1280,"height":720,"fps":60,"windowed":false,"hideCursor":false,"hdr":true});
    let launch = local_launch_request("game", &options).unwrap();
    assert_eq!(
        launch["stream_target"],
        json!({"width":1280,"height":720,"fps":60,"fullscreen":true,"hide_cursor":false})
    );
    let windowed = local_launch_request("game", &json!({"windowed":true})).unwrap();
    assert_eq!(windowed["stream_target"]["fullscreen"], json!(false));
    assert!(local_launch_request("game", &json!({"hideCursor":"yes"})).is_err());
}
#[test]
fn local_launch_uses_receiver_target_without_modifying_preferences() {
    let options = json!({"width":1280,"height":720,"fps":120,"capture":"direct"});
    let before = options.clone();
    let launch = local_launch_request("game", &options).unwrap();
    assert_eq!(
        launch,
        json!({"game":"game","stream_target":{"width":1280,"height":720,"fps":120,"fullscreen":true}})
    );
    assert_eq!(options, before);
}
#[test]
fn receiver_fps_keeps_local_range_and_limits_stream_arguments() {
    for fps in [30, 240, 241, 360] {
        let options = json!({"fps":fps});
        assert_eq!(
            local_launch_request("game", &options).unwrap()["stream_target"]["fps"],
            fps
        );
        assert!(receiver_args(p(), "game", false, &options).is_ok());
    }
    for fps in [0, 1, 29, 361] {
        let options = json!({"fps":fps});
        assert!(
            local_launch_request("game", &options).is_err(),
            "local accepted {fps}"
        );
        assert!(
            receiver_args(p(), "game", false, &options).is_err(),
            "remote accepted {fps}"
        );
    }
    assert!(
        !receiver_args(p(), "game", false, &json!({}))
            .unwrap()
            .contains(&"--fps".into())
    );
}
#[test]
fn local_launch_rejects_bad_targets_before_control() {
    for bad in [
        json!({"width":1279}),
        json!({"height":32}),
        json!({"fps":0}),
        json!({"fps":"60"}),
    ] {
        assert!(local_launch_request("game", &bad).is_err());
    }
}
#[test]
fn automatic_bitrate_is_omitted() {
    let args = receiver_args(p(), "game", false, &json!({"bitrateKbps":0})).unwrap();
    assert!(!args.contains(&"--bitrate".into()));
    assert_eq!(args[2], "game");
}
#[test]
fn maximum_bitrate_reaches_the_native_receiver_unless_automatic() {
    for absent in [json!({}), json!({"maxBitrateMbps":0})] {
        let args = receiver_args(p(), "game", false, &absent).unwrap();
        assert!(!args.contains(&"--max-bitrate".into()), "{absent}");
    }
    let args = receiver_args(p(), "game", false, &json!({"maxBitrateMbps":50})).unwrap();
    let flag = args.iter().position(|arg| arg == "--max-bitrate").unwrap();
    assert_eq!(args[flag + 1], "50");
    assert!(receiver_args(p(), "game", false, &json!({"maxBitrateMbps":361})).is_err());
}
#[test]
fn bitrate_presets_reach_the_native_receiver_without_clamping() {
    for bitrate in [180_000, 240_000, 360_000] {
        let args = receiver_args(p(), "game", false, &json!({"bitrateKbps":bitrate})).unwrap();
        let flag = args.iter().position(|arg| arg == "--bitrate").unwrap();
        assert_eq!(args[flag + 1], bitrate.to_string());
    }
    assert!(receiver_args(p(), "game", false, &json!({"bitrateKbps":360_001})).is_err());
}
#[test]
fn options_reject_invalid_controller_and_codec() {
    assert!(
        receiver_args(
            p(),
            "game",
            false,
            &json!({"controller":"/dev/input/event1;sh"})
        )
        .is_err()
    );

    assert!(receiver_args(p(), "game", false, &json!({"videoCodec":"vp9"})).is_err());
}
#[test]
fn native_route_cannot_be_injected() {
    let r = FeatureRequest {
        request_id: 1,
        method: "POST".into(),
        path: "/mygs/internal/launch".into(),
        body: None,
        if_none_match: None,
    };
    assert!(r.validate().is_err());
    assert!(!allowed_control("shutdown"));
    assert!(allowed_control("hosting.enable") && allowed_control("hosting.disable"));
}

#[test]
fn resume_has_no_launch_argument() {
    let args = receiver_args(
        p(),
        "game",
        true,
        &json!({"width":1920,"height":1080,"fps":60,"controller":"@auto"}),
    )
    .unwrap();
    assert_eq!(args[1], "resume");
    assert_eq!(args[2], "--play");
    assert!(!args.contains(&"game".into()));
}
#[test]
fn watch_names_no_game_and_plays() {
    let args = receiver_watch_args(p(), &json!({"width":1920,"height":1080,"fps":60})).unwrap();
    assert_eq!(args[1], "watch");
    assert_eq!(args[2], "--play");
    assert!(!args.iter().any(|a| a == "resume" || a == "launch"));
}
#[test]
fn no_input_argument_when_no_controller_is_chosen() {
    let has_input = |c: &str| {
        receiver_args(p(), "game", false, &json!({"controller":c}))
            .unwrap()
            .contains(&"--input".to_string())
    };
    assert!(!has_input(""));
    assert!(!has_input("@auto"));
    assert!(has_input("/dev/input/event16"));
}

#[test]
fn a_saved_profile_with_a_removed_receiver_key_still_loads() {
    let settings = normalized_settings(json!({"receiver":{"inputAwareBitrate":true}})).unwrap();
    let args = receiver_args(p(), "game", false, &settings["receiver"]).unwrap();
    assert!(!args.iter().any(|arg| arg.contains("input-aware")));
}

#[test]
fn local_launch_accepts_360_without_relaxing_stream_limits() {
    let options = json!({"fps":360,"refreshRate":144,"vrr":false});
    let target = local_launch_request("game", &options).unwrap();
    assert_eq!(target["stream_target"]["fps"], 360);
    assert_eq!(target["stream_target"]["refresh_rate"], 144);
    assert_eq!(target["stream_target"]["vrr"], false);
    let automatic = local_launch_request("game", &json!({"refreshRate":null})).unwrap();
    assert!(automatic["stream_target"].get("refresh_rate").is_none());
    assert!(local_launch_request("game", &json!({"refreshRate":361})).is_err());
    assert!(local_launch_request("game", &json!({"vrr":"true"})).is_err());
    let args = receiver_args(p(), "game", false, &options).unwrap();
    let fps = args.iter().position(|arg| arg == "--fps").unwrap();
    assert_eq!(args[fps + 1], "240");
    assert!(receiver_args(p(), "game", false, &json!({"fps":361})).is_err());
}
#[test]
fn a_games_own_stream_values_lay_over_the_general_receiver_values() {
    let mut options = default_settings()["receiver"].clone();
    options["width"] = json!(1280);
    let resolved = json!({
        "streaming.capture": {"value": "direct", "source": "game_on_device"},
        "streaming.bitrate": {"value": 40, "source": "game_on_device"},
        "input.swap_face_buttons": {"value": true, "source": "game_on_device"},
        // The general value and display values stay as the app sent them.
        "streaming.video_codec": {"value": "av1", "source": "device"},
        "display.resolution": {"value": "640x480", "source": "game_on_device"},
        "unknown.key": {"value": 1, "source": "game_on_device"},
    });
    apply_game_values(&mut options, &resolved);
    assert!(options.get("capture").is_none());
    assert_eq!(options["bitrateKbps"], 40_000);
    assert_eq!(options["swapFaceButtons"], true);
    assert_eq!(
        options["videoCodec"],
        default_settings()["receiver"]["videoCodec"]
    );
    assert_eq!(options["width"], 1280);
    assert!(options.get("unknown.key").is_none());
    let args = receiver_args(p(), "game", false, &options).unwrap();
    assert!(!args.iter().any(|arg| arg == "--capture"));
    assert!(args.windows(2).any(|v| v == ["--swap-face-buttons", "on"]));
    // Nothing resolved: the general values stay.
    let general = default_settings()["receiver"].clone();
    let mut same = general.clone();
    apply_game_values(&mut same, &Value::Null);
    assert_eq!(same, general);
}
