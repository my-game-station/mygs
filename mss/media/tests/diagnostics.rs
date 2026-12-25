use mss_media::diagnostics::{Limits, Recorder};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    time::{Duration, Instant},
};
fn root() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    fs::set_permissions(d.path(), fs::Permissions::from_mode(0o700)).unwrap();
    d
}
#[test]
fn records_exact_bytes_and_metadata_and_rejects_unsafe_roots() {
    let d = root();
    let trace = Recorder::open(d.path(), Limits::default()).unwrap();
    assert!(trace.record(
        json!({"stage":"encoded","epoch":7,"frame_id":2,"pts_ns":123}),
        Some(b"exact bytes")
    ));
    trace.finish(Duration::from_secs(2));
    let records = fs::read_to_string(trace.directory().join("events.jsonl")).unwrap();
    let row: serde_json::Value = serde_json::from_str(records.lines().next().unwrap()).unwrap();
    assert_eq!(row["frame_id"], 2);
    assert_eq!(row["pts_ns"], 123);
    assert_eq!(
        fs::read(trace.directory().join(row["payload"].as_str().unwrap())).unwrap(),
        b"exact bytes"
    );
    assert_eq!(row["sha256"].as_str().unwrap().len(), 64);
    let link = d.path().join("link");
    symlink(d.path(), &link).unwrap();
    assert!(Recorder::open(&link, Limits::default()).is_err());
    fs::set_permissions(d.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Recorder::open(d.path(), Limits::default()).is_err());
}
#[test]
fn bounded_writer_never_waits_for_disk_or_exhausted_budget() {
    let d = root();
    let trace = Recorder::open(
        d.path(),
        Limits {
            disk_bytes: 1024,
            queue_bytes: 1024,
            ..Limits::default()
        },
    )
    .unwrap();
    let start = Instant::now();
    for _ in 0..10000 {
        trace.record(json!({"stage":"encoded"}), Some(&[7; 2048]));
    }
    assert!(start.elapsed() < Duration::from_secs(1));
    trace.finish(Duration::from_secs(2));
    let stats = trace.stats();
    assert_eq!(stats.accepted, 0);
    assert_eq!(stats.rejected, 10000);
    assert!(stats.queued_bytes <= 1024);
}
#[test]
fn disabled_global_is_inert_without_initialization() {
    assert!(mss_media::diagnostics::active().is_none());
    mss_media::diagnostics::event(
        || panic!("disabled diagnostic metadata closure must remain inert"),
        None,
    );
}
#[test]
fn configuration_does_not_consume_the_video_window() {
    let d = root();
    let trace = Recorder::open(
        d.path(),
        Limits {
            duration: Duration::from_millis(30),
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(trace.record(json!({"stage":"stream_reply"}), None));
    assert!(trace.record(json!({"stage":"decoder_policy","requested":"normal"}), None));
    std::thread::sleep(Duration::from_millis(70));
    assert!(
        trace.record(
            json!({"stage":"encoded","pts_ns":123}),
            Some(b"first video")
        ),
        "startup metadata must not expire video evidence"
    );
    trace.finish(Duration::from_secs(2));
}
#[test]
fn disk_budget_exhaustion_is_reported_independently_of_queue_pressure() {
    let d = root();
    let trace = Recorder::open(
        d.path(),
        Limits {
            disk_bytes: 1024,
            queue_bytes: 8192,
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(trace.record(json!({"stage":"encoded"}), Some(&[7; 128])));
    for _ in 0..20 {
        assert!(!trace.record(json!({"stage":"encoded"}), Some(&[7; 128])));
    }
    trace.finish(Duration::from_secs(2));
    let events = fs::read_to_string(trace.directory().join("events.jsonl")).unwrap();
    let summary: serde_json::Value = serde_json::from_str(events.lines().last().unwrap()).unwrap();
    assert_eq!(summary["budget_rejected"], 20);
    assert_eq!(summary["queue_rejected"], 0);
    assert!(summary["reserved_bytes"].as_u64().unwrap() <= 1024);
}
#[test]
fn writer_failure_never_follows_a_payload_symlink_or_fails_the_producer() {
    let d = root();
    let trace = Recorder::open(d.path(), Limits::default()).unwrap();
    let target = d.path().join("sentinel");
    fs::write(&target, b"unchanged").unwrap();
    symlink(&target, trace.directory().join("00000000.bin")).unwrap();
    assert!(trace.record(
        json!({"stage":"encoded"}),
        Some(b"must not replace sentinel")
    ));
    trace.finish(Duration::from_secs(2));
    assert!(trace.stats().failed);
    assert_eq!(fs::read(&target).unwrap(), b"unchanged");
}
