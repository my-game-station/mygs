//! Local takeover's device view (`myguardian --device-view-or-native`): when the
//! view cannot start, the game still starts, without it.
use anyhow::Result;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The guardian around a game that writes a marker and exits 7, with a private home.
fn guardian(home: &Path, socket: &Path, marker: &Path) -> Result<std::process::Child> {
    Ok(Command::new(env!("CARGO_BIN_EXE_myguardian"))
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .arg("--device-view-or-native")
        .arg(socket)
        .args([
            "--",
            "/bin/sh",
            "-c",
            "echo played > \"$1\"; exit 7",
            "game",
        ])
        .arg(marker)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?)
}
fn wait(child: &mut std::process::Child, limit: Duration) -> Result<i32> {
    let began = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code().unwrap_or(-1));
        }
        if began.elapsed() > limit {
            let _ = child.kill();
            anyhow::bail!("the guardian never ended");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn without_a_host_socket_the_game_plays_native() -> Result<()> {
    let home = tempfile::tempdir()?;
    let marker = home.path().join("played");
    let mut child = guardian(home.path(), &home.path().join("missing.sock"), &marker)?;
    assert_eq!(wait(&mut child, Duration::from_secs(5))?, 7);
    assert_eq!(std::fs::read_to_string(&marker)?, "played\n");
    Ok(())
}

/// The host accepts and never says `start`: after the view's timeout (or at once, where the
/// view's setup itself fails) the game starts without it, and the host's end closes.
#[test]
fn no_start_from_the_host_plays_the_game_native() -> Result<()> {
    let home = tempfile::tempdir()?;
    let socket = home.path().join("view.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket)?;
    let marker = home.path().join("played");
    let mut child = guardian(home.path(), &socket, &marker)?;
    let (stream, _) = listener.accept()?;
    assert_eq!(wait(&mut child, Duration::from_secs(20))?, 7);
    assert_eq!(std::fs::read_to_string(&marker)?, "played\n");
    // The view's process is gone: the host reads its end closed after its first line.
    use std::io::BufRead;
    let mut lines = std::io::BufReader::new(stream).lines();
    while lines.next().transpose()?.is_some() {}
    Ok(())
}

/// A cancel during the handshake (Close, the host stopping) ends it: the game never starts,
/// not even natively, and the guardian ends as the signal says.
#[test]
fn a_cancel_during_the_handshake_never_starts_the_game() -> Result<()> {
    let home = tempfile::tempdir()?;
    let socket = home.path().join("view.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket)?;
    let marker = home.path().join("played");
    let mut child = guardian(home.path(), &socket, &marker)?;
    let (_stream, _) = listener.accept()?;
    std::thread::sleep(Duration::from_millis(300));
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    assert_eq!(
        wait(&mut child, Duration::from_secs(20))?,
        128 + libc::SIGTERM
    );
    assert!(!marker.exists(), "the game never started");
    Ok(())
}
