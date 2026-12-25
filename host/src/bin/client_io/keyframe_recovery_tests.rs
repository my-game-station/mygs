//! HEVC and AV1 loss gate on real encoder output: libx265 and libaom, a key picture every 2 frames.
use super::*;
use mss_transport::AccessUnitEncoder;

const HEVC: &[u8] =
    include_bytes!("../../../../mss/transport/tests/fixtures/hevc_key_every_2.h265");
const AV1: &[u8] = include_bytes!("../../../../mss/transport/tests/fixtures/av1_key_every_2.obu");

/// Split at each access unit delimiter (HEVC AUD NAL, AV1 temporal delimiter OBU).
fn units(stream: &'static [u8], delimiter: &[u8]) -> Vec<&'static [u8]> {
    let mut starts = (0..stream.len())
        .filter(|&i| stream[i..].starts_with(delimiter))
        .collect::<Vec<_>>();
    starts.push(stream.len());
    starts.windows(2).map(|w| &stream[w[0]..w[1]]).collect()
}

/// Sends KEY, INTER, KEY, INTER with the first INTER lost; returns the delivered PTS.
fn deliver_with_loss(codec: mss_media::VideoCodec, units: &[&[u8]]) -> Vec<u64> {
    assert_eq!(units.len(), 4);
    let now = Instant::now();
    let mut tx = AccessUnitEncoder::default();
    let mut rx = SessionMedia::for_codec(7, codec).require_source_timestamps();
    let mut delivered = Vec::new();
    for (id, unit) in units.iter().enumerate() {
        let frames = tx.encode(7, 100 * (id as u64 + 1), unit).unwrap();
        if id != 1 {
            for frame in frames {
                rx.accept(frame, now).unwrap();
            }
        }
        let [video, _] = rx.drain_timed(now + Duration::from_millis(30)).unwrap();
        for buffer in video {
            assert_eq!(buffer.payload, unit.to_vec(), "passed unchanged");
            delivered.push(buffer.pts_ns.unwrap());
        }
    }
    delivered
}

#[test]
fn hevc_gap_waits_for_the_next_irap_picture() {
    let units = units(HEVC, &[0, 0, 0, 1, 35 << 1]);
    assert_eq!(
        deliver_with_loss(mss_media::VideoCodec::Hevc, &units),
        [100, 300, 400]
    );
}

#[test]
fn av1_gap_waits_for_the_next_key_frame() {
    let units = units(AV1, &[0x12, 0x00]);
    assert_eq!(
        deliver_with_loss(mss_media::VideoCodec::Av1, &units),
        [100, 300, 400]
    );
}

#[test]
fn hevc_inter_frame_after_a_gap_is_gated_and_asks_for_a_keyframe() {
    let units = units(HEVC, &[0, 0, 0, 1, 35 << 1]);
    let now = Instant::now();
    let mut tx = AccessUnitEncoder::default();
    let mut rx =
        SessionMedia::for_codec(7, mss_media::VideoCodec::Hevc).require_source_timestamps();
    assert!(rx.needs_keyframe(), "nothing decodable yet");
    for frame in tx.encode(7, 100, units[0]).unwrap() {
        rx.accept(frame, now).unwrap();
    }
    assert_eq!(rx.drain_timed(now).unwrap()[0].len(), 1);
    assert!(!rx.needs_keyframe());
    tx.encode(7, 200, units[1]).unwrap(); // lost
    for frame in tx.encode(7, 300, units[3]).unwrap() {
        rx.accept(frame, now).unwrap();
    }
    let later = now + Duration::from_millis(30);
    assert!(rx.drain_timed(later).unwrap()[0].is_empty());
    assert!(rx.needs_keyframe());
}

/// KEY and INTER decoded, one INTER lost, then INTER units; returns the receiver and encoder.
fn receiver_after_a_loss(ref_invalidation: bool) -> (SessionMedia, AccessUnitEncoder, Instant) {
    let units = units(HEVC, &[0, 0, 0, 1, 35 << 1]);
    let now = Instant::now();
    let mut tx = AccessUnitEncoder::default();
    let mut rx =
        SessionMedia::for_codec(7, mss_media::VideoCodec::Hevc).require_source_timestamps();
    rx.ref_invalidation = ref_invalidation;
    assert_eq!(rx.lost_frames(), None, "startup needs a keyframe");
    for (pts, unit) in [(100, units[0]), (200, units[1])] {
        for frame in tx.encode(7, pts, unit).unwrap() {
            rx.accept(frame, now).unwrap();
        }
    }
    assert_eq!(rx.drain_timed(now).unwrap()[0].len(), 2);
    tx.encode(7, 300, units[1]).unwrap(); // unit 2 is lost
    for frame in tx.encode(7, 400, units[3]).unwrap() {
        rx.accept(frame, now).unwrap();
    }
    let later = now + Duration::from_millis(30);
    assert!(rx.drain_timed(later).unwrap()[0].is_empty());
    assert!(rx.needs_keyframe());
    (rx, tx, later)
}

fn recovery_point(first: u64, at: u64) -> mss_transport::MediaFrame {
    mss_transport::MediaFrame {
        kind: mss_transport::MediaKind::Control,
        epoch: 7,
        pts_ns: None,
        frame_id: at,
        payload: mss_transport::encode_frames_lost(first, at),
    }
}

#[test]
fn a_named_recovery_point_resumes_decoding_without_a_keyframe() {
    let inter = units(HEVC, &[0, 0, 0, 1, 35 << 1])[3];
    let (mut rx, mut tx, now) = receiver_after_a_loss(true);
    assert_eq!(
        rx.lost_frames(),
        Some((2, 3)),
        "units 2 and 3 are reported lost"
    );
    // A recovery point for a loss that began after ours still references lost units.
    rx.accept(recovery_point(3, 4), now).unwrap();
    for frame in tx.encode(7, 500, inter).unwrap() {
        rx.accept(frame, now).unwrap();
    }
    assert!(rx.drain_timed(now).unwrap()[0].is_empty());
    // Unit 5 references nothing from unit 2 on: it passes although it is no IRAP picture.
    rx.accept(recovery_point(2, 5), now).unwrap();
    for pts in [600, 700] {
        for frame in tx.encode(7, pts, inter).unwrap() {
            rx.accept(frame, now).unwrap();
        }
    }
    let delivered = rx.drain_timed(now).unwrap();
    let pts = delivered[0].iter().map(|b| b.pts_ns.unwrap());
    assert_eq!(pts.collect::<Vec<_>>(), [600, 700]);
    assert!(!rx.needs_keyframe());
    assert_eq!(rx.lost_frames(), None);
}

#[test]
fn an_old_host_never_gets_a_lost_frames_report() {
    let inter = units(HEVC, &[0, 0, 0, 1, 35 << 1])[3];
    let (mut rx, mut tx, now) = receiver_after_a_loss(false);
    assert_eq!(rx.lost_frames(), None, "the keyframe request is sent");
    // Without the capability a recovery point is ignored: only an IRAP picture resumes.
    rx.accept(recovery_point(2, 4), now).unwrap();
    for frame in tx.encode(7, 500, inter).unwrap() {
        rx.accept(frame, now).unwrap();
    }
    assert!(rx.drain_timed(now).unwrap()[0].is_empty());
    assert!(rx.needs_keyframe());
}

#[test]
fn three_reports_without_a_recovery_fall_back_to_a_keyframe_request() {
    let (mut rx, _tx, _now) = receiver_after_a_loss(true);
    for _ in 0..3 {
        assert_eq!(rx.lost_frames(), Some((2, 3)));
    }
    assert_eq!(rx.lost_frames(), None);
}

#[test]
fn a_rebuilt_decoder_gates_inter_frames_until_the_next_key_frame() {
    let units = units(HEVC, &[0, 0, 0, 1, 35 << 1]);
    let now = Instant::now();
    let mut tx = AccessUnitEncoder::default();
    let mut rx =
        SessionMedia::for_codec(7, mss_media::VideoCodec::Hevc).require_source_timestamps();
    let send = |tx: &mut AccessUnitEncoder, rx: &mut SessionMedia, pts: u64, unit: &[u8]| {
        for frame in tx.encode(7, pts, unit).unwrap() {
            rx.accept(frame, now).unwrap();
        }
        rx.drain_timed(now + Duration::from_millis(30)).unwrap()[0].len()
    };
    assert_eq!(send(&mut tx, &mut rx, 100, units[0]), 1);
    // The player restarted its pipeline: no loss, but the next inter frame cannot decode.
    rx.decoder_restarted();
    assert!(rx.needs_keyframe());
    assert_eq!(send(&mut tx, &mut rx, 200, units[1]), 0);
    assert_eq!(send(&mut tx, &mut rx, 300, units[2]), 1);
    assert!(!rx.needs_keyframe());
}
