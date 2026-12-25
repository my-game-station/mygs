use mss_session::{Game, SessionState};
use std::time::{Duration, Instant};

#[test]
fn grace_is_cancelled_by_reconnect_but_explicit_close_is_immediate() {
    let now = Instant::now();
    let mut s = SessionState::new(Duration::from_secs(20));
    s.start("game".into(), "device".into()).unwrap();
    assert!(s.start("other".into(), "device".into()).is_err());
    s.disconnect("device", now);
    assert!(!s.should_close(now + Duration::from_secs(19)));
    assert!(s.reconnect("device").is_ok());
    assert!(!s.should_close(now + Duration::from_secs(21)));
    assert!(s.reconnect("stranger").is_err());
    s.disconnect("device", now);
    assert!(s.should_close(now + Duration::from_secs(20)));
    s.close();
    assert!(!s.is_running());
}

#[test]
fn source_environment_cannot_override_private_display_or_audio_routing() {
    let mut g = Game {
        process_visibility: Default::default(),
        id: "fixture".into(),
        name: "Fixture".into(),
        executable: "/bin/sleep".into(),
        args: vec!["1".into()],
        cwd: None,
        env: Default::default(),
    };
    g.env.insert(
        "STEAM_COMPAT_DATA_PATH".into(),
        "/tmp/fixture-prefix".into(),
    );
    assert!(g.validate_session_environment().is_ok());
    for key in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "WAYLAND_SOCKET",
        "XDG_RUNTIME_DIR",
        "PULSE_SERVER",
        "PIPEWIRE_REMOTE",
    ] {
        g.env.insert(key.into(), "outside-session".into());
        assert!(g.validate_session_environment().is_err(), "reserved {key}");
        g.env.remove(key);
    }
}

#[test]
fn source_environment_names_must_be_posix_variable_names() {
    let mut g = Game {
        process_visibility: Default::default(),
        id: "fixture".into(),
        name: "Fixture".into(),
        executable: "/bin/sleep".into(),
        args: vec![],
        cwd: None,
        env: Default::default(),
    };
    for key in ["A", "_x", "STEAM_COMPAT_DATA_PATH", "a1"] {
        g.env.insert(key.into(), "v".into());
        assert!(g.validate_session_environment().is_ok(), "{key}");
        g.env.remove(key);
    }
    for key in ["--split-string", "-S", "1A", "A-B", "A B", "é", "A.b", ""] {
        g.env.insert(key.into(), "v".into());
        assert!(g.validate_session_environment().is_err(), "{key:?}");
        g.env.remove(key);
    }
}

#[test]
fn pid_visibility_is_an_explicit_strict_opt_in() {
    let legacy = serde_json::json!({"id":"fixture","name":"Fixture","executable":"/bin/true"});
    let game: Game = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(
        game.process_visibility,
        mss_session::ProcessVisibility::Private
    );
    let mut opted = legacy;
    opted["process_visibility"] = "host_steam".into();
    assert_eq!(
        serde_json::from_value::<Game>(opted.clone())
            .unwrap()
            .process_visibility,
        mss_session::ProcessVisibility::HostSteam
    );
    opted["process_visibility"] = "host".into();
    assert!(serde_json::from_value::<Game>(opted).is_err());
}
