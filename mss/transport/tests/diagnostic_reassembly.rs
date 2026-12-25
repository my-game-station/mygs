use mss_transport::*;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
#[test]
fn missing_au_shard_has_precise_expiry_identity_and_intact_units_survive() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let out = events.clone();
    let mut rx = AccessUnitReassembler::default();
    rx.observe(Arc::new(move |e| out.lock().unwrap().push(e)));
    let now = Instant::now();
    let mut tx = AccessUnitEncoder::default();
    let mut parts = tx.encode(7, 123, &vec![0x57; 3000]).unwrap();
    rx.push(parts.remove(0), now).unwrap();
    for part in tx.encode(7, 124, b"intact").unwrap() {
        assert_eq!(rx.push(part, now).unwrap().unwrap().payload, b"intact");
    }
    rx.expire(now + Duration::from_millis(251));
    let events = events.lock().unwrap();
    let loss = events.iter().find(|e| e.reason == "expiry").unwrap();
    assert_eq!(
        (
            loss.epoch,
            loss.frame_id,
            loss.pts_ns,
            loss.received,
            loss.expected
        ),
        (7, 0, Some(123), 1, 4)
    );
    assert!(
        events
            .iter()
            .any(|e| e.reason == "complete" && e.frame_id == 1)
    );
}
#[test]
fn wire_fragment_expiry_and_fec_recovery_are_distinct() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let out = events.clone();
    let now = Instant::now();
    let mut rx = Reassembler::default();
    rx.observe(Arc::new(move |e| out.lock().unwrap().push(e)));
    let parts = fragment_timed(MediaKind::Video, 9, 42, 123, &vec![7; 3000], 1200).unwrap();
    rx.push(&parts[0], now).unwrap();
    rx.expire(now + Duration::from_millis(251));
    let events = events.lock().unwrap();
    let loss = &events[0];
    assert_eq!(
        (
            loss.stage,
            loss.reason,
            loss.epoch,
            loss.frame_id,
            loss.received,
            loss.expected
        ),
        ("wire_fragment", "expiry", 9, 42, 1, 3)
    );
}
#[test]
fn fec_duplicate_is_reported_before_it_disappears_from_the_au_path() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let out = events.clone();
    let mut fec = FecDecoder::default();
    fec.observe(Arc::new(move |e| out.lock().unwrap().push(e)));
    let frame = || MediaFrame {
        kind: MediaKind::Video,
        epoch: 7,
        frame_id: 4,
        pts_ns: Some(123),
        payload: vec![9; 16],
    };
    assert_eq!(fec.push(frame(), Instant::now()).unwrap().len(), 1);
    assert!(fec.push(frame(), Instant::now()).unwrap().is_empty());
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(
        (events[0].stage, events[0].reason, events[0].frame_id),
        ("fec", "duplicate_original", 4)
    );
}
