//! Play here for the game on this host's own screen: what the worker does around the
//! capture, with no compositor, daemon or sound server. The capture itself is unproven until a
//! device runs it.
use super::remote_close_tests::fixture;
use super::*;

const PHONE: &str = "phone";

/// A host whose own screen plays `cup` (the daemon's `Playing`).
async fn local_host() -> (tempfile::TempDir, Arc<Mutex<Host>>) {
    let directory = tempfile::tempdir().unwrap();
    let (host, _) = fixture(directory.path());
    {
        let mut h = host.lock().await;
        h.config.name = "GamingPc".into();
        h.management.local_owner = Some("00000000-0000-4000-8000-000000000001".into());
        h.management.local_name = Some("Cuphead".into());
        attachments::local_game(
            &mut h,
            Some(("cup".into(), "instance-1".into())),
            Default::default(),
            None,
            false,
        );
    }
    (directory, host)
}

/// The state a take-over leaves once installed, without its capture session.
fn installed(h: &mut Host, since: Instant) {
    h.supervisor = mss_session::SessionState::new(Duration::ZERO);
    h.supervisor.start("cup".into(), PHONE.into()).unwrap();
    h.management.local_remote = Some(local_remote::fixture("cup", "instance-1", since));
}

#[tokio::test]
async fn a_take_over_the_daemon_cannot_reach_leaves_the_game_in_its_window() {
    let (_directory, host) = local_host().await;
    let mut h = host.lock().await;
    h.management.clients.insert(
        PHONE.into(),
        feature::TrustedClient {
            id: PHONE.into(),
            name: "Phone".into(),
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
        },
    );
    let error = local_remote::take(&mut h, PHONE, 7, None, None)
        .await
        .unwrap_err();
    let (typed, message) = launch_log::paired_refusal(&error, true);
    assert_eq!(typed.unwrap()["code"], "takeover-failed");
    assert_eq!(
        message,
        "The game could not move here. It keeps playing on the host."
    );
    // Nothing moved: the host's own game is still the one a device sees.
    assert!(h.running.is_none());
    assert!(h.management.local_remote.is_none());
    assert!(!h.supervisor.is_running());
    assert!(running_view(&h).unwrap().local);
}

#[tokio::test]
async fn the_take_over_rolls_back_without_a_stream_and_ends_with_the_local_game() {
    let (_directory, host) = local_host().await;
    let mut h = host.lock().await;
    installed(&mut h, Instant::now());
    assert_eq!(
        local_remote::tick(&mut h),
        None,
        "the device has time to stream"
    );
    installed(
        &mut h,
        Instant::now() - mygs_host::local_remote::STREAM_LIMIT,
    );
    assert_eq!(
        local_remote::tick(&mut h),
        Some(CloseReason::StreamFailed),
        "no stream: back to the window"
    );
    installed(&mut h, Instant::now());
    // The daemon says the local game ended.
    attachments::local_game(&mut h, None, Default::default(), None, false);
    assert_eq!(local_remote::tick(&mut h), Some(CloseReason::GameEnded));
}

#[tokio::test]
async fn continue_here_gives_the_game_back_to_its_window_and_starts_nothing() {
    let (_directory, host) = local_host().await;
    let mut h = host.lock().await;
    installed(&mut h, Instant::now());
    let reply = local_remote::return_to_window(&mut h).await.unwrap();
    assert_eq!(reply, serde_json::json!({"ok": true, "window": true}));
    assert!(h.management.local_remote.is_none());
    assert!(!h.supervisor.is_running());
    // The host's own game is a local game again, which a device asks before Play here.
    assert!(running_view(&h).unwrap().local);
    // With nothing taken over it is already the window.
    let again = local_remote::return_to_window(&mut h).await.unwrap();
    assert_eq!(again["window"], true);
}

#[tokio::test]
async fn any_end_of_the_session_gives_the_game_back() {
    let (_directory, host) = local_host().await;
    let mut h = host.lock().await;
    installed(&mut h, Instant::now());
    close_owned_session(&mut h, CloseReason::GraceExpired)
        .await
        .unwrap();
    assert!(h.management.local_remote.is_none());
    assert!(!h.supervisor.is_running());
    // Its joined controllers stay with the local game.
    assert!(h.management.local_pads.is_some());
}

#[tokio::test]
async fn another_game_never_closes_the_game_a_device_plays_from_this_host() {
    let (_directory, host) = local_host().await;
    let mut h = host.lock().await;
    installed(&mut h, Instant::now());
    assert!(local_remote::keeps_the_host(&h));
    let running = running_view(&h).unwrap();
    assert!(!running.local, "the device holds it now");
    assert_eq!(
        take_over::plan_launch(Some(&running), "tv", "hades", true, None),
        take_over::LaunchPlan::CloseThenStart,
        "the planner alone would replace it; launch_owned_game refuses it"
    );
}

#[tokio::test]
async fn only_the_device_that_plays_it_acts_on_the_hosts_own_game() {
    let (_directory, host) = local_host().await;
    let mut h = host.lock().await;
    installed(&mut h, Instant::now());
    assert!(local_remote::other_device(&h, PHONE).is_none());
    // Another device's Resume or Close, or its Launch of another game, gets a final answer.
    let refusal = local_remote::other_device(&h, "tv").expect("refused");
    assert_eq!(refusal.code, "host-busy");
    let launch = local_remote::refuse_launch(&h, "tv", "hades", true);
    assert_eq!(launch.map(|refusal| refusal.code), Some("host-busy"));
    // Its Launch of the same game is Play here (`a_device_takes_the_window_game_from_another`);
    // a self-stream grant still cannot move it.
    assert!(local_remote::refuse_launch(&h, "tv", "cup", true).is_none());
    let outsider = local_remote::refuse_launch(&h, "tv", "cup", false);
    assert_eq!(outsider.map(|refusal| refusal.code), Some("host-busy"));
    // With nothing taken over the planner asks; only a non-member (a self-stream) is refused.
    h.management.local_remote = None;
    h.supervisor.close();
    assert!(local_remote::other_device(&h, "tv").is_none());
    let outside = local_remote::refuse_launch(&h, "tv", "cup", false);
    assert_eq!(
        outside.map(|refusal| refusal.code),
        Some("device-not-allowed"),
        "not a group member"
    );
    assert!(
        local_remote::refuse_launch(&h, "tv", "hades", false).is_none(),
        "another game is the planner's host-busy"
    );
}

#[tokio::test]
async fn a_device_that_leaves_after_the_first_picture_can_still_close_the_game() {
    let (_directory, host) = local_host().await;
    let mut h = host.lock().await;
    installed(&mut h, Instant::now());
    local_remote::committed(&mut h);
    // The phone ends its stream first, then sends Close game on a new connection.
    let now = Instant::now();
    h.supervisor.disconnect(PHONE, now);
    assert!(!h.supervisor.should_close(now));
    assert!(may_close(
        h.supervisor.owner(),
        PHONE,
        false,
        h.supervisor.is_running()
    ));
    // A real disconnect gives the game back to the window after the hold.
    assert!(
        h.supervisor
            .should_close(now + mygs_host::local_remote::LEAVE_HOLD)
    );
    // Only this case ends the session by the grace: the game goes back to its window.
    assert!(super::roster::grace_ends_session(
        &h,
        now + mygs_host::local_remote::LEAVE_HOLD
    ));
}

#[test]
fn the_take_over_probes_encoders_through_the_injected_probe() {
    // The worker passes `mss_capture::probe_mode_in_child`; the choice never probes in this
    // process by itself.
    let probed = std::cell::Cell::new(0);
    let video = mss_media::VideoConfig {
        encoder: mss_media::Encoder::Nvenc,
        ..Default::default()
    };
    let (chosen, gpu) = local_remote::select_video(video, true, None, |video, gpu| {
        assert!(gpu);
        assert_eq!(video.encoder, mss_media::Encoder::Nvenc);
        probed.set(probed.get() + 1);
        Ok(())
    })
    .unwrap();
    assert_eq!(probed.get(), 1);
    assert_eq!(chosen.encoder, mss_media::Encoder::Nvenc);
    assert!(gpu);
}

const TV_ID: &str = "00000000-0000-4000-8000-00000000000a";

fn client(id: &str, name: &str) -> feature::TrustedClient {
    feature::TrustedClient {
        id: id.into(),
        name: name.into(),
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
    }
}

/// A daemon API socket that answers each request with `reply` and records the lines.
fn daemon(
    directory: &Path,
    reply: (u16, serde_json::Value),
) -> (PathBuf, tokio::task::JoinHandle<Vec<serde_json::Value>>) {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let folder = directory.join("daemon");
    std::fs::create_dir(&folder).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let socket = folder.join("api.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    let task = tokio::spawn(async move {
        let mut seen = vec![];
        while let Ok(Ok((stream, _))) =
            tokio::time::timeout(Duration::from_millis(300), listener.accept()).await
        {
            let mut stream = tokio::io::BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            seen.push(serde_json::from_str(&line).unwrap());
            let body = serde_json::to_vec(&reply.1).unwrap();
            let header = serde_json::json!({"status": reply.0, "content_type": "application/json", "length": body.len()});
            let stream = stream.get_mut();
            stream
                .write_all(format!("{header}\n").as_bytes())
                .await
                .unwrap();
            stream.write_all(&body).await.unwrap();
            stream.shutdown().await.unwrap();
        }
        seen
    });
    (socket, task)
}

/// D plays the window game; R presses Play: the game moves to R with no return to the
/// window, and the daemon's record names R.
#[tokio::test]
async fn a_device_takes_the_window_game_from_another() {
    let (directory, host) = local_host().await;
    let (socket, daemon) = daemon(directory.path(), (200, serde_json::json!({"pid": 42})));
    let mut h = host.lock().await;
    installed(&mut h, Instant::now());
    local_remote::committed(&mut h);
    let held = h.management.local_remote.take().unwrap();
    h.management.local_remote = Some(held.with_api_socket(socket));
    h.management.clients.insert(
        PHONE.into(),
        client("00000000-0000-4000-8000-000000000009", "Phone"),
    );
    h.management
        .clients
        .insert("tv".into(), client(TV_ID, "TV"));
    h.owner_connection = Some(7);
    assert!(local_remote::refuse_launch(&h, "tv", "cup", true).is_none());
    let plan = take_over::plan_launch(running_view(&h).as_ref(), "tv", "cup", false, None);
    assert_eq!(plan, take_over::LaunchPlan::HandOver { close_screen: true });
    hand_over(&mut h, "tv", None, true).await.unwrap();
    assert_eq!(h.supervisor.owner(), Some("tv"));
    // The capture stays: the game never went back to its window.
    let held = h
        .management
        .local_remote
        .as_ref()
        .expect("still taken over");
    assert_eq!(held.holder(), TV_ID);
    assert!(!running_view(&h).unwrap().local);
    drop(h);
    let seen = daemon.await.unwrap();
    assert_eq!(seen.len(), 1, "one take for the new device, no release");
    assert_eq!(seen[0]["body"]["op"], "take");
    assert_eq!(seen[0]["client"]["id"], TV_ID);
}

/// The daemon refuses the move: D keeps playing, nothing moved.
#[tokio::test]
async fn a_refused_move_leaves_the_window_game_with_its_device() {
    let (directory, host) = local_host().await;
    let (socket, daemon) = daemon(
        directory.path(),
        (409, serde_json::json!({"error": "takeover-failed"})),
    );
    let mut h = host.lock().await;
    installed(&mut h, Instant::now());
    let held = h.management.local_remote.take().unwrap();
    h.management.local_remote = Some(held.with_api_socket(socket));
    h.management
        .clients
        .insert("tv".into(), client(TV_ID, "TV"));
    let error = hand_over(&mut h, "tv", None, false).await.unwrap_err();
    let (typed, _) = launch_log::paired_refusal(&error, true);
    assert_eq!(typed.unwrap()["code"], "takeover-failed");
    assert_eq!(h.supervisor.owner(), Some(PHONE));
    assert_ne!(h.management.local_remote.as_ref().unwrap().holder(), TV_ID);
    drop(h);
    daemon.await.unwrap();
}
