//! `myhost launch-hold -- <program> <args>`: the primary child of the local Streamscope window
//! for a store-link launch. Streamscope's reaper stops every child once its primary
//! child exits, and Proton's `steam.exe` exits as soon as it opened the link, while the EA app
//! and the game it starts run on. The hold is a subreaper that runs the program and returns
//! only when every descendant is gone, so the window lasts as long as the game. The launch guard
//! outside the compositor still decides the end and stops the whole group.
use anyhow::{Context, Result, ensure};

/// Runs the command after `--` and waits for it and every descendant. The exit code is the
/// command's own (128 + N for a signal).
pub fn run(args: &[String]) -> Result<i32> {
    ensure!(
        args.first().is_some_and(|arg| arg == "--") && args.len() >= 2,
        "launch-hold needs -- <program> [args]"
    );
    ensure!(
        unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) } == 0,
        "cannot hold the launch's descendants"
    );
    // A stop sent to the hold reaches the program, so Proton gets the same TERM as on a direct launch.
    crate::stream_controller_devices::prepare_signals();
    let child = std::process::Command::new(&args[1])
        .args(&args[2..])
        .spawn()
        .context("launch-hold could not start its program")?;
    let pid = child.id() as i32;
    crate::stream_controller_devices::forward_signals(pid);
    let mut code = 1;
    loop {
        let mut status = 0;
        let reaped = unsafe { libc::waitpid(-1, &mut status, 0) };
        if reaped < 0 {
            match std::io::Error::last_os_error().raw_os_error() {
                Some(libc::EINTR) => continue,
                _ => break,
            }
        }
        if reaped == pid {
            code = if libc::WIFEXITED(status) {
                libc::WEXITSTATUS(status)
            } else {
                128 + libc::WTERMSIG(status)
            };
            // The pid is free now and may be reused: a later stop ends the hold itself.
            for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
                unsafe { libc::signal(signal, libc::SIG_DFL) };
            }
        }
    }
    Ok(code)
}
