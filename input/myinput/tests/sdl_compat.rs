use anyhow::{Context, Result, ensure};
use myinput::{ControllerState, InputState, LinuxInjector};
use std::{path::PathBuf, time::Duration};

#[tokio::test]
#[ignore = "requires installed SDL3 compiler/headers and owned uinput node access; no window/audio"]
async fn owned_generic_pad_maps_correctly_in_sdl_gamepad_api() -> Result<()> {
    let directory = std::env::temp_dir().join(format!(
        "mygs-sdl-pad-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    std::fs::create_dir(&directory)?;
    let source =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sdl-gamepad-recorder.c");
    let binary = directory.join("sdl-gamepad-recorder");
    let flags = std::process::Command::new("pkg-config")
        .args(["--cflags", "--libs", "sdl3"])
        .output()?;
    ensure!(flags.status.success(), "SDL3 headers/libraries missing");
    let mut command = std::process::Command::new("cc");
    command.arg(&source).arg("-o").arg(&binary);
    command.args(String::from_utf8(flags.stdout)?.split_whitespace());
    ensure!(
        command.status()?.success(),
        "failed to compile SDL3 fixture"
    );
    let mut injector = LinuxInjector::new()?;
    let node = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            for node in injector.event_nodes()? {
                if evdev::Device::open(&node).is_ok() {
                    return Ok::<_, anyhow::Error>(node);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("owned gamepad node/ACL did not appear")??;
    let mut child = tokio::process::Command::new(&binary)
        .arg(&node)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut stdout =
        tokio::io::BufReader::new(child.stdout.take().context("SDL fixture stdout missing")?);
    let mut ready = String::new();
    tokio::time::timeout(Duration::from_secs(3), stdout.read_line(&mut ready)).await??;
    ensure!(
        ready == "ready\n",
        "SDL did not initialize its owned gamepad: {ready}"
    );
    injector.apply_gamepad(&InputState {
        controller: ControllerState {
            buttons: 1 | (1 << 2) | (1 << 5),
            left_stick: [0.5, -0.25],
            right_stick: [0.75, -0.5],
            triggers: [0.25, 0.75],
            dpad: [1, -1],
            ..Default::default()
        },
        ..Default::default()
    })?;
    child
        .stdin
        .take()
        .context("SDL fixture stdin missing")?
        .write_all(b"\n")
        .await?;
    child.stdout = Some(stdout.into_inner());
    let result = tokio::time::timeout(Duration::from_secs(3), child.wait_with_output())
        .await
        .context("SDL fixture timed out")??;
    eprintln!(
        "SDL output: {}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&result.stdout)?;
    ensure!(
        result.status.success() && data["recognized"] == true && data["enumerated"] == true,
        "production virtual pad is not recognized by SDL gamepad API"
    );
    ensure!(
        data["west"] == 1 && data["north"] == 0,
        "SDL logical X/Y face buttons are swapped"
    );
    for button in ["south", "right_shoulder", "dpad_right", "dpad_up"] {
        ensure!(data[button] == 1, "SDL {button} mapping is incorrect");
    }
    for (axis, expected, tolerance) in [
        ("left_x", 16384, 4),
        ("left_y", -8192, 4),
        ("right_x", 24575, 4),
        ("right_y", -16384, 4),
        ("left_trigger", 8192, 160),
        ("right_trigger", 24575, 160),
    ] {
        let actual = data[axis].as_i64().context("axis output missing")?;
        ensure!(
            (actual - expected).abs() <= tolerance,
            "SDL {axis} actual{actual} expected{expected}; axis mapping is incorrect"
        );
    }
    injector.release()?;
    drop(injector);
    std::fs::remove_dir_all(directory)?;
    Ok(())
}
