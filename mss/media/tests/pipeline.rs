mod common;
use common::decode_rgb24;
use mss_media::*;
use std::process::{Command, Stdio};

#[test]
fn rejects_invalid_sizes() {
    let cfg = VideoConfig {
        width: 0,
        ..Default::default()
    };
    assert!(build_video_plan(&VideoSource::TestPattern, &cfg, None).is_err());
}
#[test]
fn software_encode_decodes_real_frames() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        return;
    }
    let cfg = VideoConfig {
        width: 160,
        height: 96,
        fps: 10,
        bitrate_kbps: 500,
        encoder: Encoder::Software,
        ..Default::default()
    };
    let output = build_video_plan(&VideoSource::TestPattern, &cfg, Some(5))
        .unwrap()
        .command()
        .unwrap()
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.len() > 1000);
    assert_eq!(decode_rgb24(output.stdout, &[]).len(), 160 * 96 * 3 * 5);
}
#[test]
fn vaapi_plan_uses_explicit_device_and_upload() {
    let cfg = VideoConfig {
        encoder: Encoder::Vaapi {
            device: "/dev/dri/renderD128".into(),
        },
        ..Default::default()
    };
    let p = build_video_plan(&VideoSource::TestPattern, &cfg, Some(1)).unwrap();
    assert!(p.args.iter().any(|s| s == "h264_vaapi"));
    assert!(p.args.iter().any(|s| s.contains("hwupload")));
}

#[tokio::test]
#[ignore = "requires installed NVENC driver and NVIDIA hardware"]
async fn nvenc_real_encode_probe() {
    verify_encoder_for(Encoder::Nvenc, VideoCodec::H264)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires gamescope, PipeWire, Vulkan and GStreamer NVENC; no personal game"]
async fn private_gamescope_video_produces_decodable_frames() {
    gamescope_fixture(Presentation::Private, VideoCodec::H264).await;
}
#[tokio::test]
#[ignore = "briefly displays a silent synthetic window; requires Wayland and NVENC HEVC"]
async fn mirrored_gamescope_hevc_produces_decodable_frames() {
    gamescope_fixture(Presentation::Mirrored, VideoCodec::Hevc).await;
}
/// A private graph and, on it, a compositor running a synthetic ffplay game. Keep the sink
/// alive until the session is shut down.
async fn synthetic_game(
    sink_name: &str,
    cfg: &VideoConfig,
    presentation: Presentation,
) -> (PrivateAudioSink, GamescopeSession) {
    let sink = PrivateAudioSink::create(sink_name).unwrap();
    let mut args = sink
        .game_environment()
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>();
    args.extend(
        [
            "/usr/bin/ffplay",
            "-hide_banner",
            "-loglevel",
            "error",
            "-autoexit",
            "-an",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=30",
            "-t",
            "10",
        ]
        .map(String::from),
    );
    let session = spawn_gamescope_on_graph(
        std::path::Path::new("gamescope"),
        "/usr/bin/env",
        &args,
        cfg,
        presentation,
        Some(sink.name()),
        &sink.graph().unwrap(),
    )
    .await
    .unwrap();
    (sink, session)
}
async fn gamescope_fixture(presentation: Presentation, codec: VideoCodec) {
    let cfg = VideoConfig {
        width: 320,
        height: 240,
        fps: 30,
        bitrate_kbps: 1500,
        encoder: Encoder::Nvenc,
        codec,
        ..Default::default()
    };
    let name = format!(
        "mygs_video_test_{}_{codec:?}_{presentation:?}",
        std::process::id()
    );
    let (_sink, mut session) = synthetic_game(&name, &cfg, presentation).await;
    assert!(session.eis_socket.is_absolute());
    use std::os::unix::fs::FileTypeExt;
    assert!(
        std::fs::symlink_metadata(&session.eis_socket)
            .unwrap()
            .file_type()
            .is_socket()
    );
    let plan = build_video_plan(&session.source, &cfg, Some(15)).unwrap();
    let mut capture = plan.spawn().unwrap();
    let mut encoded = Vec::new();
    use tokio::io::AsyncReadExt;
    tokio::time::timeout(
        std::time::Duration::from_secs(8),
        capture
            .take_stdout()
            .unwrap()
            .take(16 * 1024 * 1024)
            .read_to_end(&mut encoded),
    )
    .await
    .unwrap()
    .unwrap();
    capture.shutdown().await.unwrap();
    session.process.shutdown().await.unwrap();
    assert!(encoded.len() > 1000);
    assert!(decode_rgb24(encoded, &[]).len() >= 320 * 240 * 3 * 10);
}

#[tokio::test]
async fn owned_process_shutdown_reaps_child() {
    let p = CommandPlan {
        pipewire: None,
        program: "sleep".into(),
        args: vec!["20".into()],
    };
    let mut child = p.spawn().unwrap();
    child.shutdown().await.unwrap();
    assert!(child.try_wait().unwrap().is_some());
}

#[tokio::test]
#[ignore = "requires user PipeWire/Pulse server; creates/removes only owned null sink"]
async fn private_audio_captures_tone_without_changing_default() {
    use tokio::io::AsyncReadExt;
    let before = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .unwrap();
    assert!(before.status.success());
    let name = format!("mygs_test_{}", std::process::id());
    let mut sink = PrivateAudioSink::create(&name).unwrap();
    let mut capture = sink.spawn_capture().unwrap();
    let mut audio = capture.take_stdout().unwrap();
    let reader = tokio::spawn(async move {
        let mut received = vec![];
        let mut block = [0u8; 8192];
        loop {
            let n = audio.read(&mut block).await.unwrap();
            if n == 0 {
                break;
            }
            received.extend_from_slice(&block[..n]);
            if received.iter().any(|b| *b != 0) {
                return received;
            }
            if received.len() > 192000 * 4 {
                break;
            }
        }
        received
    });
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let tone = tokio::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-re",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-t",
            "1",
            "-ac",
            "2",
            "-f",
            "pulse",
            "-server",
            sink.server(),
            "-device",
            &name,
            "MyGS test tone",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), tone)
        .await
        .unwrap()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let received = tokio::time::timeout(std::time::Duration::from_secs(3), reader)
        .await
        .unwrap()
        .unwrap();
    capture.shutdown().await.unwrap();
    sink.close().unwrap();
    let after = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .unwrap();
    assert_eq!(before.stdout, after.stdout);
    assert!(received.iter().any(|b| *b != 0));
    let remaining = Command::new("pactl")
        .args(["list", "short", "sinks"])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&remaining.stdout).contains(&name));
}

#[tokio::test]
#[ignore = "requires PipeWire/Pulse; tests explicit local output tunnel to current sink"]
async fn local_playback_tunnel_keeps_system_default() {
    let before = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .unwrap();
    let target = String::from_utf8(before.stdout.clone()).unwrap();
    let mut sink =
        PrivateAudioSink::create(&format!("mygs_local_test_{}", std::process::id())).unwrap();
    sink.enable_local_playback(target.trim()).unwrap();
    let during = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .unwrap();
    assert_eq!(during.stdout, before.stdout);
    sink.close().unwrap();
    let after = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .unwrap();
    assert_eq!(after.stdout, before.stdout);
}

#[tokio::test]
#[ignore = "requires Dummy Output; never emits an automated tone to physical speakers"]
async fn local_audio_tunnel_transfers_signal_to_dummy_monitor() {
    use tokio::io::AsyncReadExt;
    let before = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .unwrap();
    if before.stdout != b"auto_null\n" {
        return;
    }
    let mut sink =
        PrivateAudioSink::create(&format!("mygs_tunnel_test_{}", std::process::id())).unwrap();
    sink.enable_local_playback("auto_null").unwrap();
    let mut capture = audio_capture_plan(None, "auto_null")
        .unwrap()
        .spawn()
        .unwrap();
    let mut audio = capture.take_stdout().unwrap();
    let reader = tokio::spawn(async move {
        let mut count = 0;
        let mut buf = [0u8; 8192];
        loop {
            let n = audio.read(&mut buf).await.unwrap();
            if n == 0 {
                return false;
            }
            if buf[..n].iter().any(|b| *b != 0) {
                return true;
            }
            count += n;
            if count > 192000 * 6 {
                return false;
            }
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let tone = tokio::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-re",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-t",
            "2",
            "-ac",
            "2",
            "-f",
            "pulse",
            "-server",
            sink.server(),
            "-device",
            sink.name(),
            "MyGS private test tone",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), tone)
        .await
        .unwrap()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let signal = tokio::time::timeout(std::time::Duration::from_secs(5), reader)
        .await
        .unwrap()
        .unwrap();
    capture.shutdown().await.unwrap();
    sink.close().unwrap();
    assert!(
        signal,
        "private audio did not reach explicit system dummy sink monitor"
    );
    let after = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .unwrap();
    assert_eq!(before.stdout, after.stdout);
}

#[test]
fn old_config_defaults_to_h264_and_codec_mux_is_explicit() {
    let cfg: VideoConfig = serde_json::from_str(r#"{"width":320,"height":240}"#).unwrap();
    assert_eq!(cfg.codec, VideoCodec::H264);
    let av1 = VideoConfig {
        codec: VideoCodec::Av1,
        encoder: Encoder::Software,
        ..Default::default()
    };
    assert!(
        build_video_plan(&VideoSource::TestPattern, &av1, Some(2)).is_err(),
        "AV1 must not be mislabeled MPEG-TS private data"
    );
}
#[tokio::test]
#[ignore = "requires NVIDIA HEVC encode hardware"]
async fn hevc_nvenc_actual_encode() {
    verify_encoder_for(Encoder::Nvenc, VideoCodec::Hevc)
        .await
        .unwrap();
}
#[tokio::test]
#[ignore = "checks real RTX3090 AV1 encode is rejected; target specific"]
async fn rtx3090_does_not_advertise_av1_nvenc() {
    assert!(
        verify_encoder_for(Encoder::Nvenc, VideoCodec::Av1)
            .await
            .is_err()
    );
}
#[test]
fn software_hevc_and_av1_decode_real_frames() {
    for codec in [VideoCodec::Hevc, VideoCodec::Av1] {
        let cfg = VideoConfig {
            width: 160,
            height: 96,
            fps: 10,
            bitrate_kbps: 500,
            encoder: Encoder::Software,
            codec,
            container: if codec == VideoCodec::Av1 {
                VideoContainer::Ivf
            } else {
                VideoContainer::MpegTs
            },
            ..Default::default()
        };
        let encoded = build_video_plan(&VideoSource::TestPattern, &cfg, Some(3))
            .unwrap()
            .command()
            .unwrap()
            .output()
            .unwrap();
        assert!(
            encoded.status.success(),
            "{codec:?}: {}",
            String::from_utf8_lossy(&encoded.stderr)
        );
        let decoded = decode_rgb24(encoded.stdout, &[]);
        assert_eq!(decoded.len(), 160 * 96 * 3 * 3, "{codec:?}");
    }
}

#[tokio::test]
#[ignore = "requires native pw-play and PipeWire; routes only to private graph"]
async fn native_pipewire_game_audio_stays_in_private_graph() {
    use tokio::io::AsyncReadExt;
    let before = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .unwrap();
    let mut sink =
        PrivateAudioSink::create(&format!("mygs_native_test_{}", std::process::id())).unwrap();
    let mut capture = sink.spawn_capture().unwrap();
    let mut stream = capture.take_stdout().unwrap();
    let reader = tokio::spawn(async move {
        let mut buf = [0u8; 8192];
        let mut count = 0;
        loop {
            let n = stream.read(&mut buf).await.unwrap();
            if n == 0 {
                return false;
            }
            if buf[..n].iter().any(|b| *b != 0) {
                return true;
            }
            count += n;
            if count > 192000 * 5 {
                return false;
            }
        }
    });
    let wav = tempfile::NamedTempFile::new().unwrap();
    let generated = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-t",
            "1",
            "-ac",
            "2",
            "-f",
            "wav",
            "-y",
        ])
        .arg(wav.path())
        .output()
        .unwrap();
    assert!(generated.status.success());
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let mut playback = tokio::process::Command::new("pw-play");
    playback
        .arg("--target")
        .arg(sink.name())
        .arg(wav.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in sink.game_environment() {
        playback.env(k, v);
    }
    let played = tokio::time::timeout(std::time::Duration::from_secs(5), playback.output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        played.status.success(),
        "{}",
        String::from_utf8_lossy(&played.stderr)
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(3), reader)
            .await
            .unwrap()
            .unwrap()
    );
    capture.shutdown().await.unwrap();
    sink.close().unwrap();
    let after = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .unwrap();
    assert_eq!(before.stdout, after.stdout);
}

#[tokio::test]
async fn cooperative_shutdown_allows_term_handler_to_flush() {
    let marker = tempfile::NamedTempFile::new().unwrap();
    let path = marker.path().to_string_lossy().into_owned();
    let plan=CommandPlan{pipewire:None,program:"/usr/bin/python3".into(),args:vec!["-c".into(),"import signal,time,sys; signal.signal(signal.SIGTERM,lambda *_: (open(sys.argv[1],'w').write('flushed'),sys.exit(0))); print('ready',flush=True); time.sleep(60)".into(),path.clone()]};
    let mut process = plan.spawn().unwrap();
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut line = String::new();
    BufReader::new(process.take_stdout().unwrap())
        .read_line(&mut line)
        .await
        .unwrap();
    assert_eq!(line.trim(), "ready");
    process.shutdown().await.unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "flushed");
}
#[tokio::test]
async fn uncooperative_shutdown_remains_bounded() {
    let plan=CommandPlan{pipewire:None,program:"/usr/bin/python3".into(),args:vec!["-c".into(),"import signal,time;signal.signal(signal.SIGTERM,signal.SIG_IGN);print('ready',flush=True);time.sleep(60)".into()]};
    let mut process = plan.spawn().unwrap();
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut line = String::new();
    BufReader::new(process.take_stdout().unwrap())
        .read_line(&mut line)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(4), process.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(process.try_wait().unwrap().is_some());
}

#[test]
fn game_audio_wrapper_masks_alsa_devices_but_keeps_gpu_paths() {
    let args=vec!["-c".into(),"import os; assert os.path.isdir('/dev/snd'); assert os.listdir('/dev/snd')==[]; assert os.path.isdir('/dev/dri'); print('isolated')".into()];
    let plan = isolate_audio_command("/usr/bin/python3", &args).unwrap();
    let output = plan.command().unwrap().output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "isolated");
}

#[tokio::test]
#[ignore = "requires a working Intel VAAPI render node; private synthetic capture only"]
async fn intel_vaapi_private_game_capture_decodes() {
    intel_gamescope_fixture(Presentation::Private, VideoCodec::H264).await;
}
#[tokio::test]
#[ignore = "brief silent synthetic window; requires Intel VAAPI HEVC and Wayland"]
async fn intel_vaapi_mirrored_game_capture_decodes() {
    intel_gamescope_fixture(Presentation::Mirrored, VideoCodec::Hevc).await;
}
async fn intel_gamescope_fixture(presentation: Presentation, codec: VideoCodec) {
    use tokio::io::AsyncReadExt;
    let mut selected = None;
    if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("renderD") {
                continue;
            }
            if std::fs::read_to_string(entry.path().join("device/vendor"))
                .ok()
                .as_deref()
                .map(str::trim)
                != Some("0x8086")
            {
                continue;
            }
            let path = format!("/dev/dri/{name}");
            if verify_encoder_for(
                Encoder::Vaapi {
                    device: path.clone(),
                },
                codec,
            )
            .await
            .is_ok()
            {
                selected = Some(path);
                break;
            }
        }
    }
    let Some(device) = selected else {
        eprintln!(
            "Conditional Intel fixture not run: no Intel render node passed actual {codec:?} encoding"
        );
        return;
    };
    let cfg = VideoConfig {
        width: 320,
        height: 240,
        fps: 30,
        bitrate_kbps: 1500,
        encoder: Encoder::Vaapi {
            device: device.clone(),
        },
        codec,
        ..Default::default()
    };
    let name = format!("mygs_intel_{}_{presentation:?}", std::process::id());
    let (_sink, mut session) = synthetic_game(&name, &cfg, presentation).await;
    let mut encoder = spawn_video(&session.source, &cfg).unwrap();
    let mut output = encoder.take_stdout().unwrap().take(16 * 1024 * 1024);
    let read = tokio::spawn(async move {
        let mut bytes = vec![];
        output.read_to_end(&mut bytes).await.unwrap();
        bytes
    });
    tokio::time::sleep(std::time::Duration::from_millis(1600)).await;
    encoder.shutdown().await.unwrap();
    session.process.shutdown().await.unwrap();
    let bytes = tokio::time::timeout(std::time::Duration::from_secs(3), read)
        .await
        .unwrap()
        .unwrap();
    assert!(
        bytes.len() > 1000,
        "Intel encoder produced no useful output"
    );
    let decoded = decode_rgb24(bytes, &[]);
    let frames = decoded.len() / (320 * 240 * 3);
    assert!(frames >= 10, "too few Intel-decoded frames: {frames}");
    eprintln!(
        "Verified {device} Intel VAAPI {codec:?} {presentation:?}: {frames} independently decoded frames"
    );
}

#[test]
fn pulse_capture_requests_five_ms_input_fragments_not_output_padding() {
    for server in [None, Some("unix:/tmp/private/native")] {
        let plan = audio_capture_plan(server, "mygs_fixture").unwrap();
        let fragment = plan
            .args
            .iter()
            .position(|a| a == "-fragment_size")
            .unwrap();
        let input = plan.args.iter().position(|a| a == "-i").unwrap();
        assert!(fragment < input);
        assert_eq!(plan.args[fragment + 1], "960");
        assert!(
            !plan
                .args
                .iter()
                .any(|a| a == "nobuffer" || a == "-itsoffset" || a == "-af")
        );
    }
}
