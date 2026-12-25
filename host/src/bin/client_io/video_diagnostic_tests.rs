//! Synthetic trace fixtures use actual AU/FEC/reassembly/ordering code. No devices.
use super::*;
use mss_media::diagnostics;
use mss_transport::{AccessUnitEncoder, FecEncoder, Reassembler, fragment_timed};
use std::{fs, process::Command};

#[test]
fn diagnostic_fixture_child() {
    let Ok(mode) = std::env::var("MYGS_VIDEO_FIXTURE") else {
        return;
    };
    let root = std::path::PathBuf::from(std::env::var_os("MYGS_VIDEO_DIAGNOSTICS").unwrap());
    diagnostics::init();
    let recorder = diagnostics::active().expect("private recorder active");
    let frame_count = if mode == "loss" { 90usize } else { 60 };
    let frame_count_arg = frame_count.to_string();
    let raw_path = root.join("synthetic.nv12");
    let encoded_path = root.join("synthetic.h264");
    let make = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=30",
            "-frames:v",
            &frame_count_arg,
            "-pix_fmt",
            "nv12",
            "-f",
            "rawvideo",
        ])
        .arg(&raw_path)
        .output()
        .unwrap();
    assert!(
        make.status.success(),
        "{}",
        String::from_utf8_lossy(&make.stderr)
    );
    let encode = Command::new("ffmpeg")
        .args([
            "-v", "error", "-f", "rawvideo", "-pix_fmt", "nv12", "-s", "160x96", "-r", "30", "-i",
        ])
        .arg(&raw_path)
        .args([
            "-frames:v",
            &frame_count_arg,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-qp",
            if mode == "compression" { "48" } else { "18" },
            "-g",
            "30",
            "-bf",
            "0",
            "-x264-params",
            "aud=1:scenecut=0:repeat-headers=1",
            "-f",
            "h264",
        ])
        .arg(&encoded_path)
        .output()
        .unwrap();
    assert!(
        encode.status.success(),
        "{}",
        String::from_utf8_lossy(&encode.stderr)
    );
    let raw = fs::read(&raw_path).unwrap();
    let encoded = fs::read(&encoded_path).unwrap();
    let mut starts = encoded
        .windows(5)
        .enumerate()
        .filter_map(|(i, w)| (w[..4] == [0, 0, 0, 1] && w[4] & 31 == 9).then_some(i))
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), frame_count);
    starts.push(encoded.len());
    let epoch = 7;
    let start = Instant::now();
    let mut encoder = AccessUnitEncoder::default();
    let mut fragments = Reassembler::default();
    fragments.observe(diagnostic_observer().unwrap());
    let mut receiver =
        SessionMedia::for_codec(epoch, mss_media::VideoCodec::H264).require_source_timestamps();
    recorder.record(serde_json::json!({"stage":"stream_reply","epoch":epoch,"video":{"codec":"h264","width":160,"height":96,"fps":30,"bitrate_kbps":null,"container":"annex_b"},"capture_clock":"common","fixture":mode}),None);
    let mut delivered = Vec::new();
    let mut fec = FecEncoder::default();
    for id in 0..frame_count {
        std::thread::sleep(Duration::from_millis(33));
        let pts = 123_456_789 + id as u64 * 33_333_333;
        let now = start + Duration::from_nanos(id as u64 * 33_333_333);
        let mut payload = encoded[starts[id]..starts[id + 1]].to_vec();
        if mode == "loss" && id == 60 {
            // Valid H264 can reuse cached parameters. Omit repeated SPS/PPS at
            // this recovery IDR to prove the decoder-input transformation is archived.
            assert_eq!(payload[4] & 31, 9);
            let slice = payload
                .windows(4)
                .position(|n| n[..3] == [0, 0, 1] && n[3] & 31 == 5)
                .unwrap();
            payload = [payload[..6].to_vec(), payload[slice..].to_vec()].concat();
        }
        recorder.record(
            serde_json::json!({"stage":"encoded","epoch":epoch,"frame_id":id,"pts_ns":pts}),
            Some(&payload),
        );
        if [0, 15, 30, 45, 60, 75].contains(&id) {
            let size = 160 * 96 * 3 / 2;
            recorder.record(serde_json::json!({"stage":"raw_sample","pts_ns":pts,"width":160,"height":96,"format":"nv12","stored_strides":[160,160],"source_strides":[160,160],"caps":"video/x-raw,format=NV12,width=160,height=96,colorimetry=bt601"}),Some(&raw[id*size..(id+1)*size]));
        }
        let mut frames = encoder.encode(epoch, pts, &payload).unwrap();
        if mode == "fec" {
            let mut protected = Vec::new();
            for frame in frames {
                protected.extend(fec.push(frame).unwrap());
            }
            protected.extend(fec.flush().unwrap());
            frames = protected;
            // Exactly one missing shard in one group is recovered by the actual FEC decoder.
            if id == 30 {
                frames.remove(0);
            }
        } else if mode == "loss" && id == 30 {
            frames.remove(0);
        }
        for frame in frames {
            for packet in fragment_timed(
                frame.kind,
                frame.epoch,
                frame.frame_id,
                frame.pts_ns.unwrap(),
                &frame.payload,
                1200,
            )
            .unwrap()
            {
                if let Some(frame) = fragments.push(&packet, now).unwrap() {
                    receiver.accept(frame, now).unwrap();
                }
            }
        }
        delivered.extend(
            receiver.drain_timed(now).unwrap()[0]
                .iter()
                .map(|b| b.pts_ns.unwrap()),
        );
    }
    delivered.extend(
        receiver
            .drain_timed(start + Duration::from_secs(3))
            .unwrap()[0]
            .iter()
            .map(|b| b.pts_ns.unwrap()),
    );
    assert_eq!(delivered.len(), 60);
    if mode == "fec" {
        assert!(receiver.recovered_frames() > 0);
    }
    recorder.finish(Duration::from_secs(3));
    // init() also opens the lifecycle trace; left open, it makes the recording incomplete.
    if let Some(lifecycle) = diagnostics::lifecycle_active() {
        lifecycle.finish(Duration::from_secs(3));
    }
    assert_eq!(recorder.stats().rejected, 0);
    fs::remove_file(raw_path).unwrap();
    fs::remove_file(encoded_path).unwrap();
}
