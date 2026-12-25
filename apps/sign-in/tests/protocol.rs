use mygs_bridge::{lifecycle::MANAGED_STDERR, sign_in_helper as protocol};
use std::process::Stdio;
use tokio::{
    process::Command,
    time::{Duration, timeout},
};

#[tokio::test]
async fn no_display_is_one_safe_failure_even_with_closed_stdin() {
    let home = tempfile::tempdir().unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_mygs-sign-in"))
        .env_clear()
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", home.path())
        .env("XDG_RUNTIME_DIR", home.path())
        .env("TMPDIR", home.path())
        .env("GDK_BACKEND", "x11")
        .env(MANAGED_STDERR, "1")
        .args([protocol::FLAG, "fixture"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let output = timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains("panic"));
    for forbidden in ["https://", "sentinel", "code=", "token=", "cookie="] {
        assert!(!stdout.contains(forbidden) && !stderr.contains(forbidden));
    }
    assert_eq!(stdout.lines().count(), 1);
    let failure = protocol::parse(&stdout).unwrap();
    assert_eq!(failure["state"], "failed");
    assert_eq!(failure["url"], "");
    assert_eq!(failure["error"], protocol::NO_DISPLAY);
}

/// Hold the host's first reply back. EOF must interrupt startup before any
/// window is built, even though GTK needs a display to enter its event loop.
#[tokio::test]
#[ignore = "desktop"]
async fn closing_stdin_interrupts_a_pending_host_request() {
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::UnixListener;
    let home = tempfile::tempdir().unwrap();
    let directory = home.path().join(mygs_library::layout::SOCKETS);
    std::fs::create_dir(&directory).unwrap();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
    let socket = directory.join("control.sock");
    let host = UnixListener::bind(&socket).unwrap();
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_mygs-sign-in"));
    command.env_clear();
    for key in ["DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY"] {
        if let Some(mut value) = std::env::var_os(key) {
            if key == "WAYLAND_DISPLAY"
                && let Some(runtime) = mygs_library::home::get().runtime.as_ref()
            {
                value = runtime.join(value).into_os_string();
            }
            command.env(key, value);
        }
    }
    let mut child = command
        .env("HOME", home.path())
        .env("XDG_RUNTIME_DIR", home.path())
        .env("TMPDIR", home.path())
        .env(MANAGED_STDERR, "1")
        .args([protocol::FLAG, "fixture"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    use tokio::io::AsyncWriteExt;
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(protocol::title_line("Fixture").as_bytes())
        .await
        .unwrap();
    let _pending = timeout(Duration::from_secs(10), host.accept())
        .await
        .unwrap()
        .unwrap();
    drop(child.stdin.take());
    let output = timeout(Duration::from_secs(3), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn webview_gpu_choice_precedes_gtk_and_threads() {
    let main = include_str!("../src/main.rs");
    let apply = main.find("mygs_bridge::webview_gpu::apply()").unwrap();
    for later in [
        "gtk::init()",
        "protocol::cancellation(",
        "bridge::initialize_log()",
    ] {
        assert!(apply < main.find(later).unwrap());
    }
}
