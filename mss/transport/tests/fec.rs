use mss_transport::*;
use std::time::{Duration, Instant};
fn frame(kind: MediaKind, id: u64) -> MediaFrame {
    MediaFrame {
        kind,
        epoch: 42,
        pts_ns: None,
        frame_id: id,
        payload: vec![id as u8 + 1; 100 + id as usize],
    }
}
fn group() -> Vec<MediaFrame> {
    let mut e = FecEncoder::default();
    (0..4)
        .flat_map(|id| e.push(frame(MediaKind::Video, id)).unwrap())
        .collect()
}
#[test]
fn recovers_exactly_one_missing_frame_without_delaying_originals() {
    let mut d = FecDecoder::default();
    let mut result = vec![];
    let now = Instant::now();
    for f in group() {
        if f.kind == MediaKind::Video && f.frame_id == 2 {
            continue;
        }
        let id = f.frame_id;
        let out = d.push(f, now).unwrap();
        if id == 0 {
            assert_eq!(out.len(), 1)
        }
        result.extend(out)
    }
    result.sort_by_key(|f| f.frame_id);
    assert_eq!(
        result,
        (0..4)
            .map(|id| frame(MediaKind::Video, id))
            .collect::<Vec<_>>()
    );
    assert_eq!(d.recovered_frames(), 1);
}
#[test]
fn two_drops_do_not_fabricate_data_and_expire_bounded() {
    let mut d = FecDecoder::default();
    let now = Instant::now();
    let mut out = vec![];
    for f in group() {
        if f.kind == MediaKind::Video && (f.frame_id == 1 || f.frame_id == 2) {
            continue;
        }
        out.extend(d.push(f, now).unwrap())
    }
    assert_eq!(out.len(), 2);
    d.expire(now + Duration::from_millis(201));
    assert_eq!(d.pending_groups(), 0);
    assert_eq!(d.buffered_bytes(), 0);
}
#[test]
fn parity_first_out_of_order_and_replay() {
    let mut g = group();
    g.reverse();
    let mut d = FecDecoder::default();
    let now = Instant::now();
    let mut out = vec![];
    for f in g {
        if f.kind == MediaKind::Video && f.frame_id == 0 {
            continue;
        }
        out.extend(d.push(f, now).unwrap())
    }
    assert_eq!(out.len(), 4);
    assert!(d.push(frame(MediaKind::Video, 0), now).unwrap().is_empty());
    assert!(
        d.push(frame(MediaKind::Video, 3), now + Duration::from_secs(1))
            .unwrap()
            .is_empty()
    );
}
#[test]
fn rejects_malformed_and_cross_epoch_metadata() {
    let mut g = group();
    let parity = g.pop().unwrap();
    let mut bad = MediaFrame {
        kind: parity.kind,
        epoch: parity.epoch,
        pts_ns: None,
        frame_id: parity.frame_id,
        payload: parity.payload.clone(),
    };
    bad.payload[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(FecDecoder::default().push(bad, Instant::now()).is_err());
    let mut d = FecDecoder::default();
    d.push(frame(MediaKind::Video, 0), Instant::now()).unwrap();
    let mut other = frame(MediaKind::Video, 1);
    other.epoch = 43;
    assert!(d.push(other, Instant::now()).is_err());
    let mut bad = parity;
    bad.payload[5] = MediaKind::Audio as u8;
    assert!(FecDecoder::default().push(bad, Instant::now()).is_err());
}
#[test]
fn legacy_large_frames_pass_through_and_budget_never_grows_unbounded() {
    let now = Instant::now();
    let mut d = FecDecoder::default();
    let large = MediaFrame {
        kind: MediaKind::Video,
        epoch: 42,
        pts_ns: None,
        frame_id: 0,
        payload: vec![4; 4000],
    };
    assert_eq!(d.push(large, now).unwrap()[0].payload.len(), 4000);
    for id in (4..10000).step_by(4) {
        let f = MediaFrame {
            kind: MediaKind::Video,
            epoch: 42,
            pts_ns: None,
            frame_id: id,
            payload: vec![2; 1128],
        };
        d.push(f, now).unwrap();
        assert!(d.pending_groups() <= 256);
        assert!(d.buffered_bytes() <= 8 * 1024 * 1024)
    }
    assert!(d.push(frame(MediaKind::Video, 0), now).unwrap().is_empty());
}

#[test]
fn timed_fec_recovers_pts_and_payload_and_rejects_timestamp_conflicts() {
    let mut encoder = FecEncoder::default();
    let mut encoded = vec![];
    for id in 0..4 {
        let mut f = frame(MediaKind::Audio, id);
        f.pts_ns = Some(id * 5_000_000);
        encoded.extend(encoder.push(f).unwrap())
    }
    let now = Instant::now();
    let mut decoder = FecDecoder::default();
    let mut output = vec![];
    for f in encoded {
        if f.kind == MediaKind::Audio && f.frame_id == 1 {
            continue;
        }
        output.extend(decoder.push(f, now).unwrap())
    }
    let recovered = output.iter().find(|f| f.frame_id == 1).unwrap();
    assert_eq!(recovered.pts_ns, Some(5_000_000));
    assert_eq!(recovered.payload, frame(MediaKind::Audio, 1).payload);
    let mut encoder = FecEncoder::default();
    let mut parity = None;
    for id in 0..4 {
        let mut f = frame(MediaKind::Video, id);
        f.pts_ns = Some(id * 10);
        for p in encoder.push(f).unwrap() {
            if p.kind == MediaKind::Parity {
                parity = Some(p)
            }
        }
    }
    let mut parity = parity.unwrap();
    parity.payload[32..40].copy_from_slice(&(MAX_PTS_NS + 1).to_be_bytes());
    assert!(FecDecoder::default().push(parity, now).is_err());
}

#[test]
fn partial_timed_groups_flush_without_phantom_originals() {
    for count in 1..4 {
        let mut encoder = FecEncoder::default();
        let mut output = vec![];
        for id in 0..count {
            let mut f = frame(MediaKind::Video, id);
            f.pts_ns = Some(id * 10);
            output.extend(encoder.push(f).unwrap())
        }
        let tail = encoder.flush().unwrap();
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].payload[6], count as u8);
        assert!(encoder.flush().unwrap().is_empty());
        output.extend(tail);
        let mut decoder = FecDecoder::default();
        let mut recovered = vec![];
        for frame in output {
            if frame.kind == MediaKind::Video && frame.frame_id == 0 {
                continue;
            }
            recovered.extend(decoder.push(frame, Instant::now()).unwrap())
        }
        recovered.sort_by_key(|f| f.frame_id);
        assert_eq!(recovered.len(), count as usize);
        for (id, frame) in recovered.iter().enumerate() {
            assert_eq!(frame.pts_ns, Some(id as u64 * 10));
        }
    }
}

#[test]
fn accounting_survives_duplicates_errors_repair_and_exact_expiry() -> anyhow::Result<()> {
    let now = Instant::now();
    let parity = || group().pop().unwrap();
    let original = |id| frame(MediaKind::Video, id);
    let mut decoder = FecDecoder::default();
    assert!(
        decoder
            .push_pair(parity(), now)?
            .into_iter()
            .all(|f| f.is_none())
    );
    assert_eq!(decoder.buffered_bytes(), 103);
    decoder.push_pair(parity(), now)?;
    let mut bad = parity();
    *bad.payload.last_mut().unwrap() ^= 1;
    assert!(decoder.push_pair(bad, now).is_err());
    assert_eq!(decoder.buffered_bytes(), 103);

    decoder.push_pair(original(3), now)?;
    decoder.push_pair(original(0), now)?;
    assert_eq!(decoder.buffered_bytes(), 306);
    let [received, repaired] = decoder.push_pair(original(2), now)?;
    assert_eq!(received, Some(original(2)));
    assert_eq!(repaired, Some(original(1)));
    assert_eq!(decoder.buffered_bytes(), 0);

    decoder.push_pair(frame(MediaKind::Audio, 0), now)?;
    decoder.push_pair(frame(MediaKind::Video, 4), now + Duration::from_millis(1))?;
    decoder.expire(now + FEC_TTL - Duration::from_nanos(1));
    assert_eq!(decoder.buffered_bytes(), 204);
    decoder.expire(now + FEC_TTL);
    assert_eq!(decoder.buffered_bytes(), 104);
    decoder.expire(now + FEC_TTL + Duration::from_millis(1));
    assert_eq!(decoder.pending_groups(), 0);
    assert_eq!(decoder.buffered_bytes(), 0);
    Ok(())
}
