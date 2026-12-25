use anyhow::{Result, ensure};
use myinput::LinuxInjector;
use std::{
    process::Command,
    time::{Duration, Instant},
};
#[test]
#[ignore = "opt-in: owned uinput recognition only; private devices, no emitted input"]
fn runtime_sdl_recognition_without_input() -> Result<()> {
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sdl-recognition.py");
    let directory = std::env::temp_dir().join(format!(
        "mygs-sdl-recognition-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    // Exclusive creation prevents overwriting an existing compiler output or symlink.
    std::fs::create_dir(&directory)?;
    struct TemporaryDirectory(std::path::PathBuf);
    impl Drop for TemporaryDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = TemporaryDirectory(directory.clone());
    let binary32 = directory.join("sdl2-recognition");
    let runtime = std::env::var_os("MYGS_TEST_STEAM_RUNTIME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| {
                std::path::PathBuf::from(home)
                    .join(".local/share/Steam/steamapps/common/SteamLinuxRuntime/steam-runtime")
            })
        })
        .ok_or_else(|| anyhow::anyhow!("set MYGS_TEST_STEAM_RUNTIME or HOME"))?;
    let source32 = script.with_file_name("sdl2-recognition.c");
    ensure!(
        Command::new("cc")
            .args(["-m32"])
            .arg(source32)
            .args(["-ldl", "-o"])
            .arg(&binary32)
            .status()?
            .success(),
        "32-bit compiler required"
    );
    // Opt-in diagnostic variant: compare automatic discovery and forced path on
    // one owned pad, with default SDL hints and the real public runtime wrapper.
    let discovery = std::env::var_os("MYGS_TEST_DISCOVERY_ONLY").is_some();
    let mut pad = LinuxInjector::new()?;
    let start = Instant::now();
    let node = loop {
        if let Some(node) = pad.event_nodes()?.into_iter().find(|p| {
            if discovery {
                p.exists()
            } else {
                std::fs::OpenOptions::new().read(true).open(p).is_ok()
            }
        }) {
            break node;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(3),
            "owned node did not appear"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let video_first = discovery && std::env::var_os("MYGS_TEST_VIDEO_FIRST").is_some();
    let scenarios = if video_first {
        [
            "32-auto-video",
            "32-auto-video-legacy",
            "32-auto-video-modern",
        ]
        .into_iter()
        .map(|mode| {
            (
                runtime.join("usr/lib/i386-linux-gnu/libSDL2-2.0.so.0.3200.10"),
                mode,
            )
        })
        .collect()
    } else if discovery {
        vec![
            (
                runtime.join("usr/lib/i386-linux-gnu/libSDL2-2.0.so.0.3200.10"),
                "32-auto",
            ),
            (
                runtime.join("usr/lib/i386-linux-gnu/libSDL2-2.0.so.0.3200.10"),
                "32",
            ),
            (
                runtime.join("usr/lib/i386-linux-gnu/libSDL2-2.0.so.0.3200.10"),
                "32-auto-runtime",
            ),
        ]
    } else {
        vec![
            (
                runtime.join("usr/lib/x86_64-linux-gnu/libSDL2-2.0.so.0.3200.10"),
                "2",
            ),
            (std::path::PathBuf::from("/usr/lib/libSDL3.so.0"), "3"),
            (
                runtime.join("usr/lib/i386-linux-gnu/libSDL2-2.0.so.0.3200.10"),
                "32",
            ),
        ]
    };
    let mut missing_auto = false;
    for (library, major) in scenarios {
        // Real sysfs/udev metadata is retained only for discovery mode. Physical
        // event/hidraw nodes remain inaccessible behind the private /dev mount.
        let mut command = Command::new("timeout");
        command
            .args([
                "--kill-after=1s",
                "5s",
                "bwrap",
                "--die-with-parent",
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--unshare-net",
                "--dir",
                "/dev/input",
                "--dev-bind",
            ])
            .arg(&node)
            .arg(&node);
        if !discovery {
            command.args(["--tmpfs", "/sys"]);
        }
        if major.starts_with("32-auto") {
            command.args(["--unsetenv", "SDL_JOYSTICK_DEVICE"]);
        } else {
            command.args(["--setenv", "SDL_JOYSTICK_DEVICE"]).arg(&node);
        }
        command.args([
            "--unsetenv",
            "SDL_GAMECONTROLLERCONFIG",
            "--unsetenv",
            "SDL_GAMECONTROLLERCONFIG_FILE",
        ]);
        if major.starts_with("32") {
            if video_first {
                command
                    .arg(runtime.join("run.sh"))
                    .arg("/usr/bin/env")
                    .arg("SDL_VIDEODRIVER=dummy");
                let preload = if major.ends_with("-legacy") {
                    runtime.join("usr/lib/i386-linux-gnu/libudev.so.0.13.4")
                } else if major.ends_with("-modern") {
                    std::path::PathBuf::from("/usr/lib32/libudev.so.1")
                } else {
                    std::path::PathBuf::new()
                };
                command.arg(format!("LD_PRELOAD={}", preload.display()));
            } else if major == "32-auto-runtime" {
                command.arg(runtime.join("run.sh"));
            }
            command.arg(&binary32).arg(library);
            if video_first {
                command.arg("video-first");
            } else if discovery {
                command.arg("default-hints");
            }
        } else {
            command
                .arg("python3")
                .arg("-I")
                .arg(&script)
                .arg(library)
                .arg(major);
        }
        let result = command.output()?;
        eprintln!(
            "scenario={major} owned_lifetime={:?} {}{}",
            start.elapsed(),
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        ensure!(result.status.success(), "recognition process failed");
        let data: serde_json::Value = serde_json::from_slice(&result.stdout)?;
        let devices = data["devices"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("missing devices"))?;
        if major.starts_with("32-auto") && devices.is_empty() {
            missing_auto = true;
            continue; // Collect the forced-path comparison before reporting failure.
        }
        ensure!(
            devices.len() == 1,
            "private namespace must contain exactly the owned pad"
        );
        ensure!(
            devices[0]["name"] == "MyGS Remote Gamepad",
            "unexpected device"
        );
        ensure!(devices[0]["recognized"] == true, "owned pad not recognized");
    }
    if discovery {
        for tool in ["udevadm", "getfacl"] {
            let mut command = Command::new("timeout");
            command.args(["--kill-after=1s", "2s", tool]);
            if tool == "udevadm" {
                command.args(["info", "--query=property", "--name"]);
            } else {
                command.arg("--absolute-names");
            }
            let output = command.arg(&node).output()?;
            eprintln!(
                "{tool} owned node {}: {}{}",
                node.display(),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
    // Never apply/release: both emit events. Drop destroys only our virtual device.
    drop(pad);
    ensure!(
        !missing_auto,
        "automatic discovery missed the owned pad; see comparison output"
    );
    ensure!(
        start.elapsed() < Duration::from_secs(30),
        "lifetime exceeded bound"
    );
    Ok(())
}
