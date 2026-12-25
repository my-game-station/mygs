//! Real guardian, fake loader and helper. No display, controller or prefix.
#[path = "support/pinned_host.rs"]
mod pinned_host;
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn mynav_failure_never_decides_game_status() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let guardian = root.join("myguardian");
    fs::copy(env!("CARGO_BIN_EXE_myguardian"), &guardian)?;
    let wine = root.join("wine64");
    fs::copy("/bin/sh", &wine)?;
    let socket = root.join("error");
    let diagnostic = std::os::unix::net::UnixDatagram::bind(&socket)?;
    diagnostic.set_read_timeout(Some(std::time::Duration::from_secs(15)))?;
    for (key, script) in [
        ("MYGS_NAV_DIAGNOSTIC", "exit 1"),
        (
            "MYGS_NAV_DIAGNOSTIC",
            "echo garbage; echo diagnostic >&2; echo garbage; exit 1",
        ),
        ("MYGS_NAV_DIAGNOSTIC", "echo garbage; exec /bin/sleep 120"),
    ] {
        fs::write(root.join("mynav.exe"), script)?;
        let mut child = Command::new(&guardian)
            .env_clear()
            .env("HOME", root)
            .env("WINEPREFIX", root)
            .env("SDL_JOYSTICK_DRIVER", "dummy")
            .env(key, &socket)
            .env("MYGS_STREAMSCOPE_HIGHLIGHT_SOCKET",root.join("mynav.sock"))
            .arg("--mynav")
            .arg(&wine)
            .args(["-c", "read reply && test \"$reply\" = finish && test -z \"$MYGS_NAV_DIAGNOSTIC$MYGS_STREAMSCOPE_HIGHLIGHT_SOCKET\""])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut message = [0; 2];
        let result = diagnostic.recv(&mut message);
        let finish = child.stdin.take().unwrap().write_all(b"finish\n");
        let status = child.wait()?;
        assert!(status.success());
        finish?;
        assert_eq!(result?, 2);
        assert_eq!(message[0], 3, "the helper never answered");
        diagnostic.set_nonblocking(true)?;
        assert_eq!(
            diagnostic.recv(&mut [0]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        diagnostic.set_nonblocking(false)?;
    }
    Ok(())
}

#[test]
fn stopping_the_guardian_stops_the_game_gracefully() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let marker = root.join("term");
    fs::write(root.join("mynav.exe"), "exit 0")?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_myguardian"))
        .env_clear()
        .env("HOME", root)
        .env("SDL_JOYSTICK_DRIVER", "dummy")
        .arg("--mynav")
        .arg("/bin/sh")
        .arg("-c")
        .arg(format!(
            "trap 'touch {}; exit 0' TERM; echo up; while :; do sleep 0.05; done",
            marker.display()
        ))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut up = [0; 3];
    std::io::Read::read_exact(child.stdout.as_mut().unwrap(), &mut up)?;
    std::thread::sleep(std::time::Duration::from_millis(200));
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    assert!(child.wait()?.success());
    assert!(marker.exists());
    Ok(())
}

#[test]
fn mynav_guardian_starts_without_a_link_time_sdl_dependency() {
    let result = Command::new("ldd")
        .env_clear()
        .arg(env!("CARGO_BIN_EXE_myguardian"))
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(!String::from_utf8_lossy(&result.stdout).contains("libSDL3"));
}

#[test]
fn mynav_preserves_exit_and_signal_while_helper_hangs() -> anyhow::Result<()> {
    use std::{
        os::unix::process::ExitStatusExt,
        time::{Duration, Instant},
    };
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let guardian = root.join("myguardian");
    fs::copy(env!("CARGO_BIN_EXE_myguardian"), &guardian)?;
    let wine = root.join("wine64");
    fs::copy("/bin/sh", &wine)?;
    fs::write(
        root.join("mynav.exe"),
        r#"echo '{"version":2,"type":"hello","helper":"mynav"}'; exec /bin/sleep 120"#,
    )?;
    for (game, expected) in [
        ("read reply; exit 7", 7),
        ("read reply; kill -TERM $$", 143),
    ] {
        let path = root.join(expected.to_string());
        let diagnostic = std::os::unix::net::UnixDatagram::bind(&path)?;
        diagnostic.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut child = Command::new(&guardian)
            .env_clear()
            .env("HOME", root)
            .env("WINEPREFIX", root)
            .env("SDL_JOYSTICK_DRIVER", "dummy")
            .env("MYGS_NAV_DIAGNOSTIC", &path)
            .arg("--mynav")
            .arg(&wine)
            .args(["-c", game])
            .stdin(Stdio::piped())
            .spawn()?;
        let mut message = [0; 2];
        let received = diagnostic.recv(&mut message);
        drop(child.stdin.take());
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if start.elapsed() > Duration::from_secs(10) {
                child.kill()?;
                child.wait()?;
                anyhow::bail!("hung helper delayed guardian exit");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(received?, 2);
        assert_eq!(message, [1, 0]);
        assert_eq!(status.signal(), (expected == 143).then_some(libc::SIGTERM));
        assert_eq!(
            status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap()),
            expected
        );
    }
    Ok(())
}

#[test]
fn mynav_attaches_to_adopted_store_after_stub_exit() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let guardian = root.join("myguardian");
    fs::copy(env!("CARGO_BIN_EXE_myguardian"), &guardian)?;
    fs::copy("/bin/sh", root.join("wine64"))?;
    fs::write(
        root.join("mynav.exe"),
        r#"echo '{"version":2,"type":"hello","helper":"mynav"}'; cat >/dev/null"#,
    )?;
    let path = root.join("error");
    let diagnostic = std::os::unix::net::UnixDatagram::bind(&path)?;
    diagnostic.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    // The store waits for reparenting before becoming a Wine process.
    let mut child=Command::new(guardian).env_clear().current_dir(root)
        .env("HOME",root).env("WINEPREFIX",root).env("SDL_JOYSTICK_DRIVER","dummy")
        .env("MYGS_NAV_DIAGNOSTIC",path).env(mygs_library::home::PIN_VARIABLE,root)
        .arg("--mynav").arg(pinned_host::mygs_host_binary()).args(["launch-hold","--","/bin/sh","-c",
            r#"exec 3<&0; (while kill -0 $$ 2>/dev/null; do sleep 0.01; done; exec ./wine64 -c 'read end') <&3 & exit 7"#])
        .stdin(Stdio::piped()).spawn()?;
    let mut message = [0; 2];
    let result = diagnostic.recv(&mut message);
    drop(child.stdin.take());
    assert_eq!(child.wait()?.code(), Some(7));
    assert_eq!(result?, 2);
    assert_eq!(message, [1, 0]);
    Ok(())
}

#[test]
fn mynav_relays_crash_signal_without_guardian_core() -> anyhow::Result<()> {
    use std::os::unix::process::ExitStatusExt;
    let dir = tempfile::tempdir()?;
    let status = Command::new(env!("CARGO_BIN_EXE_myguardian"))
        .env_clear()
        .current_dir(dir.path())
        .args(["--mynav", "/bin/sh", "-c", "ulimit -c 0; kill -ABRT $$"])
        .stderr(Stdio::null())
        .status()?;
    assert_eq!(status.signal(), Some(libc::SIGABRT));
    assert!(!status.core_dumped());
    Ok(())
}
