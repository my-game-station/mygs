//! Hardware-free regression. Run under bwrap --dev /dev (no camera/audio/GPU).
use gst::prelude::*;
use mss_capture::{CaptureKind, CaptureOptions, ClockedCapture};
use mss_media::*;
use std::{
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

// Separate supervised process, synthetic pixels only. No device factory is used.
#[test]
fn synthetic_producer_child() {
    let Ok(pattern) = std::env::var("MYGS_TEST_PATTERN") else {
        return;
    };
    gst::init().unwrap();
    let pipeline = synthetic_pipeline(&pattern);
    pipeline.set_state(gst::State::Playing).unwrap();
    let bus = pipeline.bus().unwrap();
    let deadline = Instant::now() + Duration::from_secs(55);
    while Instant::now() < deadline {
        // Node deletion deliberately leaves the supervised process alive.
        let _ = bus.timed_pop(gst::ClockTime::from_mseconds(100));
    }
    pipeline.set_state(gst::State::Null).unwrap();
}
fn synthetic_pipeline(pattern: &str) -> gst::Pipeline {
    let pipeline=gst::parse::launch(&format!("videotestsrc is-live=true pattern={pattern} ! video/x-raw,format=RGBx,width=160,height=96,framerate=30/1 ! identity name=stamp ! pipewiresink mode=provide sync=false stream-properties=\"props,media.class=Video/Source,node.name=mygs_synthetic_{pattern},mygs.capture.pts-origin=monotonic-capture-complete-v1\"" )).unwrap().downcast::<gst::Pipeline>().unwrap();
    let weak = pipeline.downgrade();
    let hold = std::env::var_os("MYGS_TEST_HOLD_VIDEO").is_some();
    pipeline
        .by_name("stamp")
        .unwrap()
        .static_pad("src")
        .unwrap()
        .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if hold {
                return gst::PadProbeReturn::Drop;
            }
            if let Some(buffer) = info.buffer_mut()
                && let (Some(pts), Some(base)) =
                    (buffer.pts(), weak.upgrade().and_then(|p| p.base_time()))
            {
                buffer.make_mut().set_pts(pts + base);
            }
            gst::PadProbeReturn::Ok
        });
    pipeline
}
struct Producer(Child);
impl Drop for Producer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn producer(graph: &PrivateMediaGraph, pattern: &str) -> Producer {
    producer_with_hold(graph, pattern, false)
}
fn producer_with_hold(graph: &PrivateMediaGraph, pattern: &str, hold: bool) -> Producer {
    let mut c = Command::new(std::env::current_exe().unwrap());
    graph.configure_child(&mut c);
    c.args(["--exact", "synthetic_producer_child", "--nocapture"])
        .env("MYGS_TEST_PATTERN", pattern)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    if hold {
        c.env("MYGS_TEST_HOLD_VIDEO", "1");
    }
    Producer(c.spawn().unwrap())
}
fn target(graph: &PrivateMediaGraph, p: &Producer) -> OwnedPipeWireTarget {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let data = graph.snapshot().unwrap();
        for item in data.as_array().unwrap() {
            if item["type"] == "PipeWire:Interface:Node"
                && item["info"]["props"]["media.class"] == "Video/Source"
                && let Ok(t) = graph.resolve_video(item["id"].as_u64().unwrap() as u32, p.0.id())
            {
                return t;
            }
        }
        assert!(Instant::now() < deadline, "synthetic node startup timeout");
        std::thread::sleep(Duration::from_millis(30));
    }
}
fn cfg() -> VideoConfig {
    VideoConfig {
        width: 160,
        height: 96,
        fps: 30,
        bitrate_kbps: 800,
        encoder: Encoder::Software,
        container: VideoContainer::AnnexB,
        ..Default::default()
    }
}
fn assert_no_sentinel_links(graph: &PrivateMediaGraph, b: &OwnedPipeWireTarget) {
    let snapshot = graph.snapshot().unwrap();
    for obj in snapshot.as_array().unwrap() {
        if obj["type"] == "PipeWire:Interface:Link" {
            assert_ne!(
                obj["info"]["output-node-id"].as_u64(),
                Some(b.node_id().into()),
                "sentinel acquired a consumer"
            );
        }
        assert_ne!(
            obj["type"], "PipeWire:Interface:Device",
            "device admitted to private graph"
        );
    }
}
#[tokio::test]
#[ignore = "run only in a minimal /dev namespace; synthetic private graph sentinel regression"]
async fn private_owned_capture_never_falls_back_to_sentinel() {
    assert!(!std::path::Path::new("/dev/snd").exists());
    assert!(!std::path::Path::new("/dev/dri").exists());
    assert!(!std::fs::read_dir("/dev").unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("video")
    }));
    let sink =
        PrivateAudioSink::create(&format!("mygs_owned_test_{}", std::process::id())).unwrap();
    let graph = sink.graph().unwrap();
    let a = producer(&graph, "white");
    let b = producer(&graph, "black");
    let target_a = target(&graph, &a);
    let target_b = target(&graph, &b);
    let source = VideoSource::OwnedPipeWire {
        target: target_a.clone(),
    };
    // B is deliberately the default only inside this owned hardware-free graph.
    let mut metadata = Command::new("pw-metadata");
    graph.configure_child(&mut metadata);
    assert!(
        metadata
            .args([
                "-r",
                graph.remote(),
                "-n",
                "default",
                "0",
                "default.video.source",
                r#"{"name":"mygs_synthetic_black"}"#
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .status()
            .unwrap()
            .success()
    );
    assert!(
        graph.resolve_video(target_a.node_id(), b.0.id()).is_err(),
        "spoofed owner must not resolve"
    );
    let connection = target_a.connect().unwrap();
    let arguments = connection.gst_arguments();
    assert!(
        arguments
            .iter()
            .any(|a| a == &format!("target-object={}", target_a.serial()))
    );
    assert!(!arguments.iter().any(|a| a.starts_with("path=")));
    assert!(arguments.iter().any(|a| a == "on-disconnect=error"));
    drop(connection);
    child_capture_is_white(&source, &graph, &target_b).await;
    let means = Arc::new(Mutex::new(Vec::new()));
    let observer = means.clone();
    let mut capture = ClockedCapture::start_with_options(
        &source,
        &cfg(),
        sink.server(),
        sink.name(),
        CaptureOptions {
            raw_video_probe: Some(Arc::new(move |_, mean| observer.lock().unwrap().push(mean))),
            ..Default::default()
        },
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut video = 0;
        while video < 6 {
            let p = capture.recv().await.unwrap().unwrap();
            assert!(p.pts_ns < 5_000_000_000);
            if p.kind == CaptureKind::Video {
                video += 1;
            }
        }
    })
    .await
    .unwrap();
    assert!(!means.lock().unwrap().is_empty());
    assert!(means.lock().unwrap().iter().all(|m| *m > 200.0));
    assert_no_sentinel_links(&graph, &target_b);
    let mut legacy = cfg();
    legacy.container = VideoContainer::MpegTs;
    let mut saved_plan = build_video_plan(&source, &legacy, Some(1)).unwrap();
    let actual_program = std::mem::replace(&mut saved_plan.program, "/bin/sh".into());
    let mut delayed = vec![
        "-c".into(),
        "sleep 0.3; exec \"$@\"".into(),
        "mygs-connect-race".into(),
        actual_program,
    ];
    delayed.append(&mut saved_plan.args);
    saved_plan.args = delayed;
    let raced_child = saved_plan.spawn().unwrap();
    // Retain one control client before deletion. Its software driver exports
    // allocate only a Node, avoiding port/client allocation parity in ID reuse.
    let mut allocator_command = Command::new("pw-cli");
    graph.configure_child(&mut allocator_command);
    let mut allocator = Producer(
        allocator_command
            .args(["-r", graph.remote()])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut destroy = Command::new("pw-cli");
    graph.configure_child(&mut destroy);
    assert!(
        destroy
            .args([
                "-r",
                graph.remote(),
                "destroy",
                &target_a.node_id().to_string()
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .status()
            .unwrap()
            .success()
    );
    assert!(
        std::path::Path::new(&format!("/proc/{}", a.0.id())).exists(),
        "producer process must still live for disconnect check"
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if capture.recv().await.is_err() {
                break;
            }
        }
    })
    .await
    .expect("node removal must produce explicit disconnect error");
    capture.stop().unwrap();
    drop(capture);
    assert!(
        target_a.connect().is_err(),
        "deleted producer must reject before connection"
    );
    assert!(ClockedCapture::start(&source, &cfg(), sink.server(), sink.name()).is_err());
    assert!(
        ClockedCapture::start_with_options(
            &source,
            &cfg(),
            sink.server(),
            sink.name(),
            CaptureOptions {
                allow_receive_clock_approximation: true,
                ..Default::default()
            }
        )
        .is_err()
    );
    let mut legacy = cfg();
    legacy.container = VideoContainer::MpegTs;
    assert!(build_video_plan(&source, &legacy, Some(1)).is_err());
    assert_no_sentinel_links(&graph, &target_b);
    // Emulate deletion after validation but before the actual plugin connection.
    assert_guarded_race_ended(raced_child).await;
    // Reuse A's numeric Node ID with a new serial and a different owned
    // synthetic publisher, including the same name and spoofed clock-origin tag.
    let mut reused = false;
    for _ in 0..32 {
        use std::io::Write;
        allocator.0.stdin.as_mut().unwrap().write_all(b"create-node spa-node-factory { factory.name=support.node.driver node.name=mygs_synthetic_white media.class=Video/Source mygs.capture.pts-origin=monotonic-capture-complete-v1 }\n").unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        let snapshot = graph.snapshot().unwrap();
        if let Some(object) = snapshot.as_array().unwrap().iter().find(|o| {
            o["id"].as_u64() == Some(target_a.node_id().into())
                && o["type"] == "PipeWire:Interface:Node"
        }) {
            assert_ne!(
                object["info"]["props"]["object.serial"].as_u64(),
                Some(target_a.serial())
            );
            reused = true;
            assert!(target_a.connect().is_err());
            assert!(ClockedCapture::start(&source, &cfg(), sink.server(), sink.name()).is_err());
            assert!(saved_plan.spawn().is_err());
            assert_no_sentinel_links(&graph, &target_b);
            break;
        }
    }
    assert!(
        reused,
        "bounded fixture did not exercise numeric node ID reuse"
    );
    drop(allocator);
    drop(a);
    assert!(target_a.check_alive().is_err());
    drop(b);
}

async fn child_capture_is_white(
    source: &VideoSource,
    graph: &PrivateMediaGraph,
    sentinel: &OwnedPipeWireTarget,
) {
    use tokio::io::AsyncReadExt;
    for container in [VideoContainer::MpegTs, VideoContainer::AnnexB] {
        let mut video = cfg();
        video.container = container;
        let mut capture = spawn_video(source, &video).unwrap();
        let output = capture.take_stdout().unwrap();
        let reader = tokio::spawn(async move {
            let mut bytes = Vec::new();
            output
                .take(2 * 1024 * 1024)
                .read_to_end(&mut bytes)
                .await
                .unwrap();
            bytes
        });
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_no_sentinel_links(graph, sentinel);
        capture.shutdown().await.unwrap();
        drop(capture);
        let bytes = reader.await.unwrap();
        assert!(bytes.len() > 100, "child route returned no encoded output");
        let mut decoder = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-i",
                "pipe:0",
                "-frames:v",
                "1",
                "-vf",
                "scale=16:16",
                "-pix_fmt",
                "gray",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = decoder.stdin.take().unwrap();
        let writer = std::thread::spawn(move || {
            use std::io::Write;
            stdin.write_all(&bytes).unwrap();
        });
        let output = decoder.wait_with_output().unwrap();
        writer.join().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout.len(), 256);
        assert!(
            output.stdout.iter().all(|v| *v > 200),
            "child route captured sentinel pixels"
        );
    }
}

async fn assert_guarded_race_ended(mut child: OwnedProcess) {
    use tokio::io::AsyncReadExt;
    let mut stdout = child.take_stdout().unwrap();
    let mut data = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stdout.read_to_end(&mut data))
        .await
        .expect("production identity guard did not terminate raced child")
        .unwrap();
    assert!(data.is_empty(), "stale target delivered bytes");
    assert!(
        child.try_wait().is_err(),
        "guard must report source identity loss"
    );
    child.shutdown().await.unwrap();
}

#[test]
#[ignore = "run only in a minimal /dev namespace; inherited routing overrides"]
fn native_routing_overrides_are_sanitized_without_global_mutation() {
    assert!(!std::path::Path::new("/dev/snd").exists());
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([
        "--ignored",
        "--exact",
        "private_owned_capture_never_falls_back_to_sentinel",
        "--nocapture",
    ]);
    for key in [
        "PIPEWIRE_NODE",
        "PIPEWIRE_AUTOCONNECT",
        "PIPEWIRE_PROPS",
        "PIPEWIRE_REMOTE",
        "PIPEWIRE_CONFIG_DIR",
        "PIPEWIRE_CONFIG_NAME",
        "SPA_PLUGIN_DIR",
    ] {
        command.env(key, "untrusted-route");
    }
    command.env("PIPEWIRE_NO_CONFIG", "true");
    assert!(
        command
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .status()
            .unwrap()
            .success()
    );
}

#[tokio::test]
#[ignore = "run only in a minimal /dev namespace; owned graph teardown/replacement"]
async fn graph_and_original_fd_outlive_consumers_and_replacement_is_rejected() {
    use std::os::fd::AsRawFd;
    assert!(!std::path::Path::new("/dev/snd").exists());
    let mut sink =
        PrivateAudioSink::create(&format!("mygs_lifetime_{}", std::process::id())).unwrap();
    let graph = sink.graph().unwrap();
    let remote = graph.remote().to_owned();
    let producer = producer(&graph, "white");
    let target = target(&graph, &producer);
    let connection = target.connect().unwrap();
    let fd = connection.fd();
    let weak = Arc::downgrade(&connection);
    let mut video = cfg();
    video.container = VideoContainer::MpegTs;
    let source = VideoSource::OwnedPipeWire {
        target: target.clone(),
    };
    // Verify child environments erase inherited routing and client config overrides.
    let mut environment = Command::new("/usr/bin/env");
    environment
        .env("PIPEWIRE_NODE", "sentinel")
        .env("PIPEWIRE_PROPS", "node.dont-fallback=false");
    graph.configure_child(&mut environment);
    let env = environment.output().unwrap();
    let env = String::from_utf8(env.stdout).unwrap();
    assert!(
        !env.lines()
            .any(|s| s.starts_with("PIPEWIRE_NODE=") || s.starts_with("PIPEWIRE_PROPS="))
    );
    let mut plan = build_video_plan(&source, &video, Some(10)).unwrap();
    // Plan owns its unused original socket; substitute a fresh connection so the
    // exact fd under test is the one consumed by this child.
    let old = plan.pipewire.replace(connection.clone()).unwrap();
    plan.args = plan
        .args
        .iter()
        .map(|s| {
            if s == &format!("fd={}", old.fd()) {
                format!("fd={fd}")
            } else {
                s.clone()
            }
        })
        .collect();
    drop(old);
    let mut child = plan.spawn().unwrap();
    assert!(
        plan.command().is_err(),
        "one protocol socket cannot serve an independent second client"
    );
    drop(plan);
    drop(connection);
    sink.close().unwrap();
    drop(sink);
    drop(graph);
    assert!(weak.upgrade().is_some());
    assert!(unsafe { libc::fcntl(fd, libc::F_GETFD) } >= 0);
    assert!(std::path::Path::new(&remote).exists());
    child.shutdown().await.unwrap();
    drop(child);
    assert!(weak.upgrade().is_none());
    assert_eq!(unsafe { libc::fcntl(fd, libc::F_GETFD) }, -1);
    // Replace the socket's server while retaining the old saved target. SO_PEERCRED
    // plus process birth must reject the impostor before a protocol connection.
    let socket = std::os::unix::net::UnixStream::connect(&remote).unwrap();
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of_val(&cred) as libc::socklen_t;
    assert_eq!(
        unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut size,
            )
        },
        0
    );
    assert_eq!(unsafe { libc::kill(cred.pid, libc::SIGKILL) }, 0);
    tokio::time::sleep(Duration::from_millis(60)).await;
    let _ = std::fs::remove_file(&remote);
    let _impostor = std::os::unix::net::UnixListener::bind(&remote).unwrap();
    assert!(target.connect().is_err());
    drop(socket);
    drop(producer);
    drop(source);
    drop(target);
    assert!(
        !std::path::Path::new(&remote).exists(),
        "owned socket was not cleaned"
    );
}

#[tokio::test]
#[ignore = "run only in a minimal /dev namespace; native identity loss before first frame"]
async fn native_identity_loss_aborts_before_first_frame_but_healthy_slow_source_stays_open() {
    assert!(!std::path::Path::new("/dev/snd").exists());
    let sink =
        PrivateAudioSink::create(&format!("mygs_native_loss_{}", std::process::id())).unwrap();
    let graph = sink.graph().unwrap();
    let producer = producer_with_hold(&graph, "white", true);
    let target = target(&graph, &producer);
    let source = VideoSource::OwnedPipeWire {
        target: target.clone(),
    };
    let mut capture = ClockedCapture::start(&source, &cfg(), sink.server(), sink.name()).unwrap();
    let until = tokio::time::Instant::now() + Duration::from_millis(600);
    while tokio::time::Instant::now() < until {
        if let Ok(packet) = tokio::time::timeout(Duration::from_millis(100), capture.recv()).await {
            assert_eq!(
                packet.unwrap().unwrap().kind,
                CaptureKind::Audio,
                "held source unexpectedly sent video"
            );
        }
        capture
            .check()
            .expect("healthy source without its first frame must remain open");
    }
    let mut destroy = Command::new("pw-cli");
    graph.configure_child(&mut destroy);
    assert!(
        destroy
            .args([
                "-r",
                graph.remote(),
                "destroy",
                &target.node_id().to_string()
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(2), capture.recv())
            .await
            .unwrap()
            .is_err()
    );
    let start = Instant::now();
    capture.stop().unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "worker source loss must not wait for plugin NULL"
    );
    drop(producer);
}

#[tokio::test]
#[ignore = "run only in a minimal /dev namespace; stalled native worker containment"]
async fn stalled_native_worker_is_killed_and_reaped_within_stop_deadline() {
    assert!(!std::path::Path::new("/dev/snd").exists());
    let sink =
        PrivateAudioSink::create(&format!("mygs_worker_stop_{}", std::process::id())).unwrap();
    let graph = sink.graph().unwrap();
    let producer = producer_with_hold(&graph, "white", true);
    let target = target(&graph, &producer);
    let mut capture = ClockedCapture::start(
        &VideoSource::OwnedPipeWire {
            target: target.clone(),
        },
        &cfg(),
        sink.server(),
        sink.name(),
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), capture.recv())
        .await
        .unwrap()
        .unwrap();
    let snapshot = graph.snapshot().unwrap();
    let items = snapshot.as_array().unwrap();
    let consumer = items
        .iter()
        .find(|o| {
            o["type"] == "PipeWire:Interface:Node"
                && o["info"]["props"]["target.object"].as_u64().or_else(|| {
                    o["info"]["props"]["target.object"]
                        .as_str()
                        .and_then(|v| v.parse().ok())
                }) == Some(target.serial())
        })
        .unwrap();
    let client_id = consumer["info"]["props"]["client.id"].as_u64().unwrap();
    let owner = items
        .iter()
        .find(|o| o["id"].as_u64() == Some(client_id))
        .unwrap();
    // SO_PEERCRED records the process which connected the inherited socket.
    // That is the parent; the private consumer name identifies its worker.
    assert_eq!(
        owner["info"]["props"]["pipewire.sec.pid"].as_u64(),
        Some(std::process::id().into())
    );
    let name = consumer["info"]["props"]["node.name"].as_str().unwrap();
    let original_fd = name.rsplit('_').next().unwrap().parse::<i32>().unwrap();
    assert!(unsafe { libc::fcntl(original_fd, libc::F_GETFD) } >= 0);
    let pid = name
        .strip_prefix("mygs_capture_")
        .unwrap()
        .split('_')
        .next()
        .unwrap()
        .parse::<i32>()
        .unwrap();
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let parent = stat
        .rsplit_once(") ")
        .unwrap()
        .1
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u32>()
        .unwrap();
    assert_eq!(
        parent,
        std::process::id(),
        "only the owned helper may be stalled"
    );
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    let began = Instant::now();
    capture.stop().unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "stalled worker teardown exceeded deadline"
    );
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "worker was not reaped"
    );
    assert!(capture.recv().await.unwrap().is_none());
    assert!(
        unsafe { libc::fcntl(original_fd, libc::F_GETFD) } >= 0,
        "original fd must remain reserved until capture is dropped"
    );
    drop(capture);
    assert_eq!(
        unsafe { libc::fcntl(original_fd, libc::F_GETFD) },
        -1,
        "original fd should close only after helper reaping and capture drop"
    );
    drop(producer);
}

#[tokio::test]
#[ignore = "run only in a minimal /dev namespace; software native codec/PTS roundtrip"]
async fn worker_preserves_software_video_and_audio_clock_across_live_bitrate_changes() {
    assert!(!std::path::Path::new("/dev/snd").exists());
    let sink =
        PrivateAudioSink::create(&format!("mygs_worker_codec_{}", std::process::id())).unwrap();
    let graph = sink.graph().unwrap();
    let producer = producer(&graph, "white");
    let target = target(&graph, &producer);
    for codec in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1] {
        let mut config = cfg();
        config.codec = codec;
        if codec == VideoCodec::Av1 {
            config.container = VideoContainer::Obu;
        }
        let mut capture = ClockedCapture::start(
            &VideoSource::OwnedPipeWire {
                target: target.clone(),
            },
            &config,
            sink.server(),
            sink.name(),
        )
        .unwrap();
        let mut bytes = Vec::new();
        let mut pts = Vec::new();
        let mut audio = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            while pts.len() < 18 || audio.len() < 40 {
                let packet = capture.recv().await.unwrap().unwrap();
                assert!(packet.pts_ns < 5_000_000_000);
                if packet.kind == CaptureKind::Video {
                    if codec != VideoCodec::Av1 {
                        assert!(
                            packet.payload.starts_with(&[0, 0, 0, 1])
                                || packet.payload.starts_with(&[0, 0, 1])
                        );
                    }
                    pts.push(packet.pts_ns);
                    if pts.len() == 5 || pts.len() == 12 {
                        // FFmpeg SVT-AV1 uses a fixed rate. Still decode and
                        // check its picture and clock just like the live encoders.
                        let control = capture.bitrate_control();
                        assert_eq!(
                            control.is_some(),
                            mss_capture::supports_live_bitrate(&config),
                            "{codec:?} host and worker disagree about live bitrate"
                        );
                        if codec == VideoCodec::Av1 && software_av1_encoder() == "libsvtav1" {
                            assert!(control.is_none());
                        } else {
                            control
                                .expect("live software encoder")
                                .set(if pts.len() == 5 { 400 } else { 800 })
                                .unwrap();
                        }
                    }
                    bytes.extend_from_slice(&packet.payload);
                } else {
                    assert_eq!(packet.payload.len(), 960);
                    audio.push(packet.pts_ns);
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "{codec:?} timed out with {} video and {} audio packets",
                pts.len(),
                audio.len()
            )
        });
        assert!(pts.windows(2).all(|p| p[0] < p[1]));
        assert!(audio.windows(2).all(|p| p[1] - p[0] == 5_000_000));
        assert!(capture.clock_base_time_ns().is_some());
        capture.stop().unwrap();
        let mut decoder = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                match codec {
                    VideoCodec::Av1 => "obu",
                    VideoCodec::H264 => "h264",
                    VideoCodec::Hevc => "hevc",
                },
                "-i",
                "pipe:0",
                "-frames:v",
                "18",
                "-vf",
                "scale=16:16",
                "-pix_fmt",
                "gray",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = decoder.stdin.take().unwrap();
        let writer = std::thread::spawn(move || {
            use std::io::Write;
            stdin.write_all(&bytes).unwrap();
        });
        let output = decoder.wait_with_output().unwrap();
        writer.join().unwrap();
        assert!(
            output.status.success(),
            "{codec:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout.len(), 18 * 256);
        assert!(output.stdout.iter().all(|v| *v > 200));
    }
    drop(producer);
}
