//! AU shards and their parity fit one datagram at every negotiated packet size, and
//! a lost shard is still repaired.
use mss_transport::*;
use std::time::Instant;

fn parts(frame: &MediaFrame, mtu: usize) -> Vec<bytes::Bytes> {
    // The host's largest headers: stamped video, timed parity.
    match (frame.kind, frame.pts_ns) {
        (MediaKind::Video, Some(pts)) => fragment_capture_stamped(
            frame.epoch,
            frame.frame_id,
            pts,
            Some(7),
            Some(2_500),
            &frame.payload,
            mtu,
        ),
        (_, Some(pts)) => fragment_timed(
            frame.kind,
            frame.epoch,
            frame.frame_id,
            pts,
            &frame.payload,
            mtu,
        ),
        _ => fragment_epoch(frame.kind, frame.epoch, frame.frame_id, &frame.payload, mtu),
    }
    .unwrap()
}

#[test]
fn fec_shards_fit_one_datagram_and_repair_at_every_packet_size() {
    let unit: Vec<u8> = (0..20_000u32).map(|i| i as u8).collect();
    let mut shard_counts = Vec::new();
    for packet in [MIN_PACKET, STANDARD_PACKET, LARGE_PACKET] {
        let mtu = packet - UDP_TOKEN_LEN;
        for scheme in ["xor", "adaptive", "reed-solomon"] {
            let (mut units, mut fec) = match scheme {
                "xor" => (AccessUnitEncoder::default(), FecEncoder::default()),
                "adaptive" => (
                    AccessUnitEncoder::with_adaptive_fec(),
                    FecEncoder::adaptive(8),
                ),
                _ => (AccessUnitEncoder::default(), FecEncoder::reed_solomon(4)),
            };
            let shards = units
                .encode_sized(3, 1_000, &unit, au_shard_bytes(packet))
                .unwrap();
            assert!(
                shards
                    .iter()
                    .all(|s| s.payload.len() <= au_shard_bytes(packet))
            );
            if scheme == "xor" {
                shard_counts.push(shards.len());
            }
            let mut sent = Vec::new();
            for shard in shards {
                sent.extend(fec.push(shard).unwrap());
            }
            sent.extend(fec.flush().unwrap());
            assert!(sent.iter().any(|f| f.kind == MediaKind::Parity), "{scheme}");

            let mut rx = Reassembler::default();
            let mut decoder = FecDecoder::default();
            let mut aus = AccessUnitReassembler::default();
            let mut whole = None;
            let now = Instant::now();
            let mut dropped = false;
            for frame in &sent {
                let datagrams = parts(frame, mtu);
                assert_eq!(datagrams.len(), 1, "{scheme} at {packet}: one datagram");
                assert!(datagrams[0].len() <= mtu);
                if frame.kind == MediaKind::Video && !dropped {
                    dropped = true;
                    continue;
                }
                let Some(frame) = rx.push(&datagrams[0], now).unwrap() else {
                    continue;
                };
                for frame in decoder.push(frame, now).unwrap() {
                    if frame.kind == MediaKind::Video
                        && let Some(au) = aus.push(frame, now).unwrap()
                    {
                        whole = Some(au.payload);
                    }
                }
            }
            assert_eq!(decoder.recovered_frames(), 1, "{scheme} at {packet}");
            assert_eq!(whole.as_deref(), Some(&unit[..]), "{scheme} at {packet}");
            assert_eq!(rx.take_capture_time_ms(), Some(2.5));
            // Encrypted UDP has less room for the same MGS5 data and MGS3 parity.
            for frame in &sent {
                assert_eq!(
                    parts(frame, mtu - MEDIA_TAG_LEN).len(),
                    1,
                    "{scheme} at {packet}"
                );
            }
        }
    }
    // About 15% fewer shards per frame at the large size.
    assert!(shard_counts[2] < shard_counts[1] && shard_counts[1] < shard_counts[0]);
}

#[test]
fn receiver_rejects_au_shards_no_sender_makes() {
    let mut aus = AccessUnitReassembler::default();
    let mut shard = AccessUnitEncoder::default()
        .encode_sized(1, 0, &[1; 5_000], au_shard_bytes(LARGE_PACKET))
        .unwrap()
        .remove(0);
    shard.payload.push(0);
    assert!(aus.push(shard, Instant::now()).is_err());
    assert!(
        AccessUnitEncoder::default()
            .encode_sized(1, 0, &[1; 5_000], au_shard_bytes(LARGE_PACKET) + 1)
            .is_err()
    );
}
