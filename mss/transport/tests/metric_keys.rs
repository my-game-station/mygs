use mss_transport::*;
use std::time::Instant;

fn keys(list: &[&str]) -> Vec<String> {
    list.iter().map(|k| k.to_string()).collect()
}

#[test]
fn metric_keys_round_trip_through_a_control_frame() {
    let sent = keys(&["game_fps", "frame_time_ms"]);
    let payload = encode_metric_keys(&sent).unwrap();
    assert_eq!(payload[0], CONTROL_METRIC_KEYS);
    let parts = fragment_epoch(MediaKind::Control, 7, 3, &payload, 1200).unwrap();
    let mut reassembler = Reassembler::default();
    let mut frame = None;
    for part in parts {
        frame = reassembler.push(&part, Instant::now()).unwrap().or(frame);
    }
    let frame = frame.unwrap();
    assert_eq!((frame.kind, frame.epoch), (MediaKind::Control, 7));
    assert_eq!(decode_metric_keys(&frame.payload), Some(sent));
}

#[test]
fn empty_set_and_duplicates() {
    assert_eq!(
        decode_metric_keys(&encode_metric_keys(&[]).unwrap()),
        Some(vec![])
    );
    let mut dup = vec![CONTROL_METRIC_KEYS];
    dup.extend(br#"{"keys":["a","a","b"]}"#);
    assert_eq!(decode_metric_keys(&dup), Some(keys(&["a", "b"])));
}

#[test]
fn bad_input_is_refused_and_other_control_messages_pass_through() {
    assert!(encode_metric_keys(&keys(&["Bad Key"])).is_err());
    assert!(encode_metric_keys(&vec!["k".to_string(); 65]).is_err());
    assert_eq!(decode_metric_keys(&[CONTROL_KEYFRAME]), None);
    assert_eq!(decode_metric_keys(&[CONTROL_METRIC_KEYS, b'x']), None);
    let mut bad = vec![CONTROL_METRIC_KEYS];
    bad.extend(br#"{"keys":["ok","NO"]}"#);
    assert_eq!(decode_metric_keys(&bad), None);
}

#[test]
fn frames_lost_round_trips_through_a_control_frame_and_refuses_other_payloads() {
    let payload = encode_frames_lost(7, u64::MAX);
    let mut rx = Reassembler::default();
    let mut frame = None;
    for part in fragment_epoch(MediaKind::Control, 9, 3, &payload, 1200).unwrap() {
        frame = rx.push(&part, std::time::Instant::now()).unwrap().or(frame);
    }
    assert_eq!(
        decode_frames_lost(&frame.unwrap().payload),
        Some((7, u64::MAX))
    );
    assert_eq!(decode_frames_lost(&encode_frames_lost(4, 4)), Some((4, 4)));
    assert_eq!(decode_frames_lost(&encode_frames_lost(5, 4)), None);
    assert_eq!(decode_frames_lost(&[CONTROL_KEYFRAME]), None);
    assert_eq!(decode_frames_lost(&payload[..16]), None);
    // Its own control byte: never mistaken for a delivery report (byte 3), whatever the length.
    let delivery = mss_transport::DeliveryReport::default().encode();
    assert_eq!(payload[0], 6);
    assert_ne!(delivery[0], payload[0]);
    assert_eq!(decode_frames_lost(&delivery), None);
    let mut as_delivery = payload.clone();
    as_delivery.resize(21, 0);
    assert!(mss_transport::DeliveryReport::decode(&as_delivery).is_none());
    assert_eq!(decode_metric_keys(&payload), None);
}
