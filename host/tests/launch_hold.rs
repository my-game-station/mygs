//! `myhost launch-hold`: it returns only once every descendant of its program is gone,
//! with the program's own exit code, so a program that exits at once while what it started runs
//! on keeps Streamscope's window open.
#[path = "support/pinned_host.rs"]
mod pinned_host;
use pinned_host::*;
use std::time::{Duration, Instant};

#[test]
fn the_hold_waits_for_what_its_program_left_running() {
    let started = Instant::now();
    let status = mygs_host()
        .args(["launch-hold", "--", "/bin/sh", "-c", "sleep 1 & exit 3"])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(3));
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "the hold returned while the program's child still ran"
    );
}

#[test]
fn the_hold_needs_a_program() {
    let status = mygs_host().args(["launch-hold"]).status().unwrap();
    assert!(!status.success());
}

#[test]
fn the_hold_passes_a_stop_to_its_program() {
    let dir = std::env::temp_dir().join(format!("hold-stop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (ready, saved) = (dir.join("ready"), dir.join("saved"));
    let script = format!(
        "trap 'touch {saved}; exit 7' TERM; touch {ready}; while :; do sleep 0.05; done",
        saved = saved.display(),
        ready = ready.display()
    );
    let mut hold = mygs_host()
        .args(["launch-hold", "--", "/bin/sh", "-c", &script])
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !ready.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "program did not start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    unsafe { libc::kill(hold.id() as i32, libc::SIGTERM) };
    let status = hold.wait().unwrap();
    assert!(saved.exists(), "the program never saw the stop");
    assert_eq!(status.code(), Some(7));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_stop_after_the_program_exited_ends_the_hold() {
    let mut hold = mygs_host()
        .args([
            "launch-hold",
            "--",
            "/bin/sh",
            "-c",
            "sleep 20 >/dev/null 2>&1 & exit 0",
        ])
        .spawn()
        .unwrap();
    // The shell is gone once the hold's only children are the sleep it left behind.
    let children = format!("/proc/{0}/task/{0}/children", hold.id());
    let waiting = Instant::now();
    loop {
        let pids = std::fs::read_to_string(&children).unwrap_or_default();
        let comms: Vec<String> = pids
            .split_whitespace()
            .map(|pid| std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default())
            .collect();
        if !comms.is_empty() && comms.iter().all(|comm| comm.trim() == "sleep") {
            break;
        }
        assert!(
            waiting.elapsed() < Duration::from_secs(30),
            "the program never exited"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // The hold resets its handlers just after reaping the shell: repeat the stop until it lands.
    let started = Instant::now();
    let status = loop {
        unsafe { libc::kill(hold.id() as i32, libc::SIGTERM) };
        std::thread::sleep(Duration::from_millis(500));
        if let Some(status) = hold.try_wait().unwrap() {
            break status;
        }
        assert!(started.elapsed() < Duration::from_secs(15));
    };
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "the stop went to the program's freed pid instead of ending the hold"
    );
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(status.signal(), Some(libc::SIGTERM));
}
