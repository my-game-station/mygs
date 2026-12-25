use myinput::{InputState, IsolatedInput};
use std::{path::PathBuf, time::Duration};

#[tokio::test]
#[ignore = "starts bounded synthetic native Wayland fixture in private gamescope"]
async fn keyboard_and_mouse_reach_only_owned_native_wayland_compositor() {
    use mss_media::{Presentation, VideoConfig, spawn_gamescope};
    let directory = std::env::temp_dir().join(format!(
        "mygs-ei-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&directory).unwrap();
    let binary = directory.join("recorder");
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/event-recorder.c");
    let flags = std::process::Command::new("pkg-config")
        .args(["--cflags", "--libs", "sdl3"])
        .output()
        .unwrap();
    let mut cc = std::process::Command::new("cc");
    cc.arg(source).arg("-o").arg(&binary);
    cc.args(String::from_utf8(flags.stdout).unwrap().split_whitespace());
    assert!(cc.status().unwrap().success());
    let first = directory.join("target.log");
    let second = directory.join("sentinel.log");
    let config = VideoConfig {
        width: 640,
        height: 360,
        fps: 30,
        ..Default::default()
    };
    let args = |log: &std::path::Path| {
        vec![
            "SDL_VIDEODRIVER=wayland".into(),
            binary.display().to_string(),
            log.display().to_string(),
        ]
    };
    let mut target = spawn_gamescope(
        "/usr/bin/env",
        &args(&first),
        &config,
        Presentation::Private,
        None,
    )
    .await
    .unwrap();
    let mut sentinel = spawn_gamescope(
        "/usr/bin/env",
        &args(&second),
        &config,
        Presentation::Private,
        None,
    )
    .await
    .unwrap();
    let mut gamepad = myinput::LinuxInjector::new().unwrap();
    assert!(
        gamepad
            .apply(&InputState {
                keyboard_keys: vec![30],
                ..Default::default()
            })
            .is_err(),
        "global keyboard fallback must refuse input"
    );
    let mut input = IsolatedInput::connect(&target.eis_socket).await.unwrap();
    eprintln!("isolated input negotiated mask={:x}", input.capabilities());
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if std::fs::read_to_string(&first)
                .unwrap_or_default()
                .contains("ready")
                && std::fs::read_to_string(&second)
                    .unwrap_or_default()
                    .contains("ready")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // Give the compositor focus management time to select the only mapped surface.
    for _ in 0..10 {
        input.pump().unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let sentinel_baseline = std::fs::read_to_string(&second).unwrap();
    let state = InputState {
        keyboard_keys: vec![30],
        mouse_delta: [11, 7],
        mouse_buttons: 1,
        ..Default::default()
    };
    input.apply(&state).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    input.release().unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let got = std::fs::read_to_string(&first).unwrap();
    let untouched = std::fs::read_to_string(&second).unwrap();
    eprintln!("target: {got}; sentinel: {untouched}");
    target.process.shutdown().await.unwrap();
    sentinel.process.shutdown().await.unwrap();
    assert!(
        got.contains("key "),
        "target native Wayland app did not receive keyboard: {got}"
    );
    assert!(
        got.contains("mouse "),
        "target native Wayland app did not receive mouse: {got}"
    );
    assert_eq!(
        untouched, sentinel_baseline,
        "input escaped target compositor"
    );
    let kernel_devices = std::fs::read_to_string("/proc/bus/input/devices").unwrap();
    assert!(
        !kernel_devices.contains("MyGS Remote Keyboard")
            && !kernel_devices.contains("MyGS Remote Mouse")
            && !kernel_devices.contains("MyGS Remote Touchscreen"),
        "global desktop injection device exists"
    );
    std::fs::remove_dir_all(directory).unwrap();
}
