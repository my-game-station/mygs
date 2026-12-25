use mss_transport::*;
use std::time::{Duration, Instant};
#[test]
fn shards_reorder_and_preserve_whole_au_pts() {
    let bytes = vec![37; 20000];
    let frames = AccessUnitEncoder::default()
        .encode(42, 123, &bytes)
        .unwrap();
    assert!(frames.iter().all(|f| f.payload.len() <= 940));
    let mut receiver = AccessUnitReassembler::default();
    let mut output = None;
    for frame in frames.into_iter().rev() {
        if let Some(au) = receiver.push(frame, Instant::now()).unwrap() {
            output = Some(au)
        }
    }
    let out = output.unwrap();
    assert_eq!(out.payload, bytes);
    assert_eq!(out.pts_ns, Some(123));
    assert_eq!(out.frame_id, 0);
    assert_eq!(receiver.pending_bytes(), 0);
}
#[test]
fn each_au_aligns_outer_shard_ids_without_phantom_frames() {
    let mut e = AccessUnitEncoder::default();
    assert_eq!(e.encode(42, 0, &[1; 100]).unwrap()[0].frame_id, 0);
    assert_eq!(e.encode(42, 1, &[2; 100]).unwrap()[0].frame_id, 4);
}
#[test]
fn incomplete_unit_expires_and_rejects_late_fragments() {
    let now = Instant::now();
    let mut e = AccessUnitEncoder::default();
    let mut frames = e.encode(42, 1, &[3; 3000]).unwrap();
    let mut r = AccessUnitReassembler::default();
    assert!(r.push(frames.remove(0), now).unwrap().is_none());
    r.expire(now + Duration::from_millis(251));
    for f in frames {
        assert!(
            r.push(f, now + Duration::from_millis(252))
                .unwrap()
                .is_none()
        )
    }
    assert_eq!(r.pending_units(), 0);
}
#[test]
fn rejects_pts_conflicts_oversize_unknown_and_bounds_memory() {
    let now = Instant::now();
    let mut e = AccessUnitEncoder::default();
    assert!(e.encode(42, 0, &vec![0; MAX_FRAME + 1]).is_err());
    let mut f = e.encode(42, 1, &[0; 3000]).unwrap();
    let mut r = AccessUnitReassembler::default();
    r.push(f.remove(0), now).unwrap();
    f[0].pts_ns = Some(2);
    assert!(r.push(f.remove(0), now).is_err());
    for _ in 0..20 {
        let f = e.encode(42, 3, &vec![0; 1024 * 1024]).unwrap().remove(0);
        r.push(f, now).unwrap();
        assert!(r.pending_units() <= 8 && r.pending_bytes() <= 8 * 1024 * 1024)
    }
}

#[test]
fn timed_au_survives_one_missing_shard_per_partial_fec_group() {
    let bytes = vec![57; 20000];
    let shards = AccessUnitEncoder::default()
        .encode(42, 123456, &bytes)
        .unwrap();
    let mut encoder = FecEncoder::default();
    let mut packets = vec![];
    for shard in shards {
        packets.extend(encoder.push(shard).unwrap())
    }
    packets.extend(encoder.flush().unwrap());
    let mut decoder = FecDecoder::default();
    let mut units = AccessUnitReassembler::default();
    let mut result = None;
    for packet in packets {
        if packet.kind == MediaKind::Video && packet.frame_id.is_multiple_of(4) {
            continue;
        }
        for frame in decoder.push(packet, Instant::now()).unwrap() {
            if let Some(unit) = units.push(frame, Instant::now()).unwrap() {
                result = Some(unit)
            }
        }
    }
    let result = result.unwrap();
    assert_eq!(result.payload, bytes);
    assert_eq!(result.pts_ns, Some(123456));
}

#[test]
fn maximum_au_obeys_age_bound_and_next_unit_recovers_without_stale_tail() {
    let now = Instant::now();
    let mut encoder = AccessUnitEncoder::default();
    let payload = vec![0x57; MAX_FRAME];
    let frames = encoder.encode(42, 1, &payload).unwrap();
    let mut timely = AccessUnitReassembler::default();
    let mut stale = AccessUnitReassembler::default();
    let mut complete = None;
    for (index, frame) in frames.into_iter().enumerate() {
        let duplicate = MediaFrame {
            kind: frame.kind,
            epoch: frame.epoch,
            pts_ns: frame.pts_ns,
            frame_id: frame.frame_id,
            payload: frame.payload.clone(),
        };
        complete = timely
            .push(frame, now + Duration::from_millis(200))
            .unwrap()
            .or(complete);
        let arrival = if index == 0 {
            now
        } else {
            now + Duration::from_millis(251)
        };
        assert!(stale.push(duplicate, arrival).unwrap().is_none());
        assert!(stale.pending_bytes() <= 8 * 1024 * 1024);
    }
    assert_eq!(complete.unwrap().payload, payload);
    assert_eq!(stale.pending_bytes(), 0);
    // The next valid recovery AU retains its gap and PTS; no expired tail is
    // revived or renumbered into a contiguous reference sequence.
    let recovery = [
        0, 0, 0, 1, 0x67, 0x42, 0, 0x1e, 0x80, 0, 0, 0, 1, 0x68, 0xc0, 0, 0, 0, 1, 0x65, 0xb8,
    ];
    let frame = encoder.encode(42, 2, &recovery).unwrap().remove(0);
    let recovered = stale
        .push(frame, now + Duration::from_millis(252))
        .unwrap()
        .unwrap();
    assert_eq!(recovered.frame_id, 1);
    assert_eq!(recovered.pts_ns, Some(2));
    assert_eq!(recovered.payload, recovery);
}

/// After one whole protected unit, feeds the shards of a six-shard unit except `lost`, and
/// none of its parity.
fn can_complete_without(lost: &[u64]) -> bool {
    let now = Instant::now();
    let mut encoder = FecEncoder::default();
    let mut tx = AccessUnitEncoder::default();
    let mut fec = FecDecoder::default();
    let mut units = AccessUnitReassembler::default();
    let mut first = encoder
        .push(tx.encode(1, 5, &[1]).unwrap().remove(0))
        .unwrap();
    first.extend(encoder.flush().unwrap());
    for frame in first {
        for frame in fec.push(frame, now).unwrap() {
            units.push(frame, now).unwrap();
        }
    }
    let payload = vec![7; 5 * (AU_SHARD_BYTES - AU_HEADER) + 1];
    let shards = tx.encode(1, 10, &payload).unwrap();
    assert_eq!(shards.len(), 6);
    // Shard ids restart on a group boundary: 4..10 here.
    let lost: Vec<u64> = lost.iter().map(|id| id + 4).collect();
    for shard in shards {
        if lost.contains(&shard.frame_id) {
            continue;
        }
        for frame in fec.push(shard, now).unwrap() {
            assert!(units.push(frame, now).unwrap().is_none());
        }
    }
    units.fec_can_complete(1, &fec)
}

#[test]
fn a_stream_without_parity_is_never_fec_completable() {
    let now = Instant::now();
    let mut fec = FecDecoder::default();
    let mut units = AccessUnitReassembler::default();
    let payload = vec![7; AU_SHARD_BYTES];
    let mut shards = AccessUnitEncoder::default()
        .encode(1, 10, &payload)
        .unwrap();
    shards.pop();
    for shard in shards {
        for frame in fec.push(shard, now).unwrap() {
            assert!(units.push(frame, now).unwrap().is_none());
        }
    }
    assert!(!units.fec_can_complete(0, &fec));
}

#[test]
fn a_unit_is_fec_completable_only_while_each_group_misses_one_shard_and_its_parity() {
    // FEC groups of four: the unit's shards 0..4 and its tail 4..6.
    assert!(can_complete_without(&[1]));
    assert!(can_complete_without(&[1, 5]));
    assert!(!can_complete_without(&[1, 2]));
    assert!(!can_complete_without(&[0, 1, 2, 3, 4, 5]));
    // Every shard of group 0 lost: no cached group can ever repair them.
    assert!(!can_complete_without(&[0, 1, 2, 3]));
}

#[test]
fn parity_that_cannot_repair_ends_fec_completability() {
    let now = Instant::now();
    let mut encoder = FecEncoder::default();
    let mut fec = FecDecoder::default();
    let mut units = AccessUnitReassembler::default();
    let payload = vec![7; 3 * (AU_SHARD_BYTES - AU_HEADER) + 1];
    for shard in AccessUnitEncoder::default()
        .encode(1, 10, &payload)
        .unwrap()
    {
        let lost = shard.frame_id < 2;
        for frame in encoder.push(shard).unwrap() {
            if lost && frame.kind == MediaKind::Video {
                continue;
            }
            for frame in fec.push(frame, now).unwrap() {
                assert!(units.push(frame, now).unwrap().is_none());
            }
        }
    }
    assert_eq!(fec.awaiting_parity(MediaKind::Video, 0), None);
    assert!(!units.fec_can_complete(0, &fec));
}
#[test]
fn a_distant_unit_cannot_expire_a_flowing_stream_but_follows_an_outage() {
    let now = Instant::now();
    let mut e = AccessUnitEncoder::default();
    let mut units = (0..2000)
        .map(|pts| e.encode(42, pts, &[1]).unwrap().pop())
        .collect::<Vec<_>>();
    let mut r = AccessUnitReassembler::default();
    let mut id = |unit: usize, at| {
        r.push(units[unit].take().unwrap(), at)
            .unwrap()
            .map(|au| au.frame_id)
    };
    assert_eq!(id(0, now), Some(0));
    assert_eq!(id(1999, now), None);
    assert_eq!(id(1, now), Some(1));
    // Nothing near for the unit lifetime: a real outage, so the stream moves on.
    let later = now + Duration::from_millis(250);
    assert_eq!(id(1500, later), Some(1500));
    assert_eq!(id(2, later), None);
}
