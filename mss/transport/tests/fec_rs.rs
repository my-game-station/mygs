use mss_transport::{
    AccessUnitEncoder, FEC_MAX_BYTES, FEC_MAX_GROUPS, FEC_RS_MAX_SOURCE, FEC_TTL, FecDecoder,
    FecEncoder, MediaFrame, MediaKind, fec_source_id,
};
use std::time::{Duration, Instant};

fn shard(id: u64) -> MediaFrame {
    MediaFrame {
        kind: MediaKind::Video,
        epoch: 7,
        pts_ns: Some(1000 + id / 64),
        frame_id: id,
        // Uneven lengths: a rebuilt shard must come back at its own length.
        payload: (0..40 + (id as usize * 37) % 900)
            .map(|i| (i as u64 * 31 + id) as u8)
            .collect(),
    }
}

/// One access unit of `sources` shards as sent: originals, then parity.
fn block(width: usize, sources: u64) -> Vec<MediaFrame> {
    let mut encoder = FecEncoder::reed_solomon(width);
    let mut sent = vec![];
    for id in 0..sources {
        sent.extend(encoder.push(shard(id)).unwrap());
    }
    sent.extend(encoder.flush().unwrap());
    sent
}

/// Deliver `sent` without the frames at the `lost` positions; returns the plain IDs delivered.
fn receive(decoder: &mut FecDecoder, sent: Vec<MediaFrame>, lost: &[usize]) -> Vec<u64> {
    let now = Instant::now();
    let mut ids = vec![];
    for (position, frame) in sent.into_iter().enumerate() {
        if !lost.contains(&position) {
            for frame in decoder.push(frame, now).unwrap() {
                assert_eq!(frame, shard(frame.frame_id));
                ids.push(frame.frame_id);
            }
        }
    }
    ids.sort_unstable();
    ids
}

#[test]
fn any_k_of_n_rebuilds_the_block_and_one_loss_more_does_not() {
    // 20 originals at width 4: 5 parity shards, sent at positions 20..25.
    for lost in [
        vec![0, 1, 2, 3, 4],
        vec![3, 9, 15, 19, 22],
        vec![0, 19, 20, 21, 24],
        vec![20, 21, 22, 23, 24],
        vec![7],
    ] {
        let mut decoder = FecDecoder::default();
        let ids = receive(&mut decoder, block(4, 20), &lost);
        assert_eq!(ids, (0..20).collect::<Vec<_>>(), "lost {lost:?}");
        let originals = lost.iter().filter(|position| **position < 20).count();
        assert_eq!(decoder.recovered_frames(), originals as u64);
        // With every parity shard lost the complete block waits out its lifetime, as with XOR.
        let waiting = originals == 0 && lost.len() == 5;
        assert_eq!(decoder.pending_groups(), usize::from(waiting));
        assert_eq!(decoder.buffered_bytes() == 0, !waiting);
    }
    let mut decoder = FecDecoder::default();
    let ids = receive(&mut decoder, block(4, 20), &[0, 1, 2, 3, 4, 5]);
    assert_eq!(ids, (6..20).collect::<Vec<_>>());
    assert_eq!(decoder.recovered_frames(), 0);
    assert!(!decoder.rs_can_repair(0) && decoder.pending_groups() == 1);
}

#[test]
fn a_burst_that_defeats_xor_groups_is_rebuilt() {
    // Eight packets in a row: two XOR groups of four would lose everything in them.
    let burst: Vec<usize> = (40..48).collect();
    let mut decoder = FecDecoder::default();
    let ids = receive(&mut decoder, block(8, 64), &burst);
    assert_eq!(ids, (0..64).collect::<Vec<_>>());
    assert_eq!(decoder.recovered_frames(), 8);

    let mut encoder = FecEncoder::adaptive(4);
    let mut sent = vec![];
    for id in 0..64 {
        sent.extend(encoder.push(shard(id)).unwrap());
    }
    let mut decoder = FecDecoder::default();
    let lost: Vec<usize> = (50..58).collect();
    assert!(receive(&mut decoder, sent, &lost).len() < 64);
}

#[test]
fn a_long_access_unit_is_split_into_blocks_and_repairs_wait_for_parity() {
    let sources = FEC_RS_MAX_SOURCE as u64 + 44;
    let sent = block(8, sources);
    assert_eq!(sent.len(), 300 + 32 + 6);
    // The first block's parity follows its last original.
    assert_eq!(sent[FEC_RS_MAX_SOURCE].kind, MediaKind::Parity);
    assert!(sent[..256].iter().all(|f| f.kind == MediaKind::Video));
    let ids: Vec<u64> = sent[..256]
        .iter()
        .map(|frame| fec_source_id(frame.frame_id))
        .collect();
    assert_eq!(ids, (0..256).collect::<Vec<_>>());
    assert!(sent.windows(2).all(|pair| pair[0].kind != MediaKind::Video
        || pair[1].kind != MediaKind::Video
        || pair[0].frame_id < pair[1].frame_id));

    let mut decoder = FecDecoder::default();
    let now = Instant::now();
    let mut delivered = 0;
    for (position, frame) in sent.into_iter().enumerate() {
        if position == 5 || position == 6 || position == 290 + 32 {
            continue;
        }
        delivered += decoder.push(frame, now).unwrap().len();
        if position == 100 {
            assert!(decoder.rs_can_repair(5) && decoder.rs_can_repair(6));
            assert!(!decoder.rs_can_repair(7));
        }
    }
    assert_eq!(delivered as u64, sources);
    assert_eq!(decoder.recovered_frames(), 3);
    assert!(!decoder.rs_can_repair(5));
}

#[test]
fn one_decoder_reads_old_and_new_hosts_and_xor_stays_byte_identical() {
    // A host that was not asked for Reed-Solomon sends exactly the XOR stream.
    let mut fixed = FecEncoder::default();
    let mut parity = None;
    for id in 0..4 {
        let frames = fixed.push(shard(id)).unwrap();
        assert_eq!(frames[0], shard(id));
        parity = frames.into_iter().nth(1);
    }
    let parity = parity.unwrap();
    assert_eq!(&parity.payload[..4], b"AFEC");
    assert_eq!(parity.frame_id, MediaKind::Video as u64);

    // XOR, then Reed-Solomon, then no parity, then XOR again on one decoder, as the
    // adaptive ratio and the scheme switch do within one stream.
    let mut decoder = FecDecoder::default();
    let now = Instant::now();
    let mut units = AccessUnitEncoder::with_adaptive_fec();
    let mut delivered = 0;
    let mut expected = 0;
    for mode in [0, 1, 2, 0, 1] {
        let mut encoder = match mode {
            0 => Some(FecEncoder::adaptive(4)),
            1 => Some(FecEncoder::reed_solomon(4)),
            _ => None,
        };
        let frames = units.encode(7, 5, &[9; 9000]).unwrap();
        expected += frames.len();
        let mut sent = vec![];
        for frame in frames {
            match &mut encoder {
                Some(encoder) => sent.extend(encoder.push(frame).unwrap()),
                None => sent.push(frame),
            }
        }
        if let Some(encoder) = &mut encoder {
            sent.extend(encoder.flush().unwrap());
        }
        // Lose the second shard whenever parity can bring it back.
        for (position, frame) in sent.into_iter().enumerate() {
            if position != 1 || mode == 2 {
                delivered += decoder.push(frame, now).unwrap().len();
            }
        }
    }
    assert_eq!(delivered, expected);
    assert_eq!(decoder.recovered_frames(), 4);

    // Audio keeps its XOR groups beside Reed-Solomon video.
    let mut encoder = FecEncoder::reed_solomon(4);
    let audio = encoder
        .push(MediaFrame {
            kind: MediaKind::Audio,
            ..shard(0)
        })
        .unwrap();
    assert_eq!(audio[0].frame_id, 0);
}

#[test]
fn damaged_or_conflicting_parity_is_refused() {
    let sent = block(4, 8);
    let now = Instant::now();
    let parity = |edit: &dyn Fn(&mut MediaFrame)| {
        let mut frame = MediaFrame {
            payload: sent[8].payload.clone(),
            ..sent[8]
        };
        edit(&mut frame);
        frame
    };
    for edit in [
        (&|f: &mut MediaFrame| f.payload[5] = 200) as &dyn Fn(&mut MediaFrame),
        &|f| f.payload[6] = 2,
        &|f| f.payload[7] = 1,
        &|f| f.payload.truncate(20),
        &|f| f.payload.push(0),
        &|f| f.frame_id += 1,
    ] {
        assert!(FecDecoder::default().push(parity(edit), now).is_err());
    }
    // A second parity frame that disagrees on the block shape.
    let mut decoder = FecDecoder::default();
    decoder.push(parity(&|_| {}), now).unwrap();
    assert!(
        decoder
            .push(
                parity(&|f| {
                    f.payload[4] = 9;
                    f.payload[6] = 1;
                    f.frame_id += 1;
                }),
                now
            )
            .is_err()
    );
    // An original the parity says cannot exist.
    let mut wide = FecEncoder::reed_solomon(4);
    let mut stray = None;
    for id in 0..12 {
        stray = wide.push(shard(id)).unwrap().into_iter().next();
    }
    assert!(decoder.push(stray.unwrap(), now).is_err());
}

#[test]
fn incomplete_blocks_stay_inside_the_group_and_byte_budget_and_expire() {
    let mut decoder = FecDecoder::default();
    let start = Instant::now();
    let mut id = 0;
    for round in 0..600 {
        let mut encoder = FecEncoder::reed_solomon(8);
        let mut sent = vec![];
        // Long blocks first, to reach the byte budget before the group budget.
        let sources = if round < 40 { 256 } else { 4 };
        for _ in 0..sources {
            sent.extend(encoder.push(shard(id)).unwrap());
            id += 1;
        }
        sent.extend(encoder.flush().unwrap());
        // Too many losses to rebuild: the block can only wait.
        let lost = sources / 2;
        for frame in sent.into_iter().skip(lost as usize) {
            decoder
                .push(frame, start + Duration::from_micros(round))
                .unwrap();
            assert!(decoder.pending_groups() <= FEC_MAX_GROUPS);
            assert!(decoder.buffered_bytes() <= FEC_MAX_BYTES);
        }
    }
    assert!(decoder.pending_groups() > 100);
    decoder.expire(start + FEC_TTL + Duration::from_millis(1));
    assert_eq!(decoder.pending_groups(), 0);
    assert_eq!(decoder.buffered_bytes(), 0);
}

/// Prints the cost of one 4K frame; run with `--release -- --nocapture` for real numbers.
#[test]
fn benchmark_encode_and_decode_time_per_4k_frame() {
    // 150 kB is one frame of a 72 Mbit/s 60 Hz stream.
    const FRAMES: u32 = 50;
    let payload: Vec<u8> = (0..150_000u32)
        .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
        .collect();
    for width in [8, 4, 2] {
        let mut units = AccessUnitEncoder::with_adaptive_fec();
        let mut encode = Duration::ZERO;
        let mut decode = Duration::ZERO;
        let mut decoder = FecDecoder::default();
        let now = Instant::now();
        let (mut sources, mut parity) = (0, 0);
        for _ in 0..FRAMES {
            let frames = units.encode(7, 5, &payload).unwrap();
            sources = frames.len();
            let mut encoder = FecEncoder::reed_solomon(width);
            let began = Instant::now();
            let mut sent = vec![];
            for frame in frames {
                sent.extend(encoder.push(frame).unwrap());
            }
            sent.extend(encoder.flush().unwrap());
            encode += began.elapsed();
            parity = sent.len() - sources;
            // The worst case that still rebuilds: as many originals lost as parity arrived.
            let began = Instant::now();
            let mut delivered = 0;
            for frame in sent.into_iter().skip(parity) {
                delivered += decoder.push(frame, now).unwrap().len();
            }
            decode += began.elapsed();
            assert_eq!(delivered, sources);
        }
        println!(
            "Reed-Solomon 4K frame: {sources} shards + {parity} parity (1 per {width}): encode {:?}, receive and rebuild {parity} lost {:?}",
            encode / FRAMES,
            decode / FRAMES
        );
    }
}

fn audio(id: u64) -> MediaFrame {
    MediaFrame {
        kind: MediaKind::Audio,
        epoch: 7,
        pts_ns: Some(5_000_000 * id),
        frame_id: id,
        payload: vec![id as u8; 60 + id as usize % 7],
    }
}

/// Audio ids 0..count as sent by `encoder`, flushed at the end.
fn audio_sent(mut encoder: FecEncoder, count: u64) -> Vec<MediaFrame> {
    let mut sent = vec![];
    for id in 0..count {
        sent.extend(encoder.push(audio(id)).unwrap());
    }
    sent.extend(encoder.flush().unwrap());
    sent
}

#[test]
fn reed_solomon_audio_rebuilds_two_losses_in_one_group() {
    let sent = audio_sent(FecEncoder::default().with_audio_reed_solomon(), 8);
    // Two groups of 4 originals, each followed at once by its 2 parity shards.
    assert_eq!(sent.len(), 12);
    assert!(sent[4].kind == MediaKind::Parity && sent[5].kind == MediaKind::Parity);
    assert_eq!(fec_source_id(sent[6].frame_id), 4);
    let mut decoder = FecDecoder::default();
    let now = Instant::now();
    let mut ids = vec![];
    // Originals 1 and 2 of the first group are lost.
    for (position, frame) in sent.into_iter().enumerate() {
        if position != 1 && position != 2 {
            for frame in decoder.push(frame, now).unwrap() {
                assert_eq!(frame, audio(frame.frame_id));
                ids.push(frame.frame_id);
            }
        }
    }
    ids.sort_unstable();
    assert_eq!(ids, (0..8).collect::<Vec<_>>());
    assert_eq!(decoder.recovered_frames(), 2);
    assert_eq!(decoder.pending_groups(), 0);
}

#[test]
fn audio_reed_solomon_and_xor_interoperate_with_one_decoder() {
    // An older host keeps XOR audio: one loss per group, still read by the same decoder.
    let mut decoder = FecDecoder::default();
    let now = Instant::now();
    let mut delivered = 0;
    for (position, frame) in audio_sent(FecEncoder::default(), 8).into_iter().enumerate() {
        if position != 1 {
            delivered += decoder.push(frame, now).unwrap().len();
        }
    }
    assert_eq!((delivered, decoder.recovered_frames()), (8, 1));
    // Reed-Solomon audio beside Reed-Solomon video with the same ids keeps them apart.
    let mut encoder = FecEncoder::reed_solomon(4).with_audio_reed_solomon();
    let mut sent = vec![];
    for id in 0..4 {
        sent.extend(encoder.push(shard(id)).unwrap());
        sent.extend(encoder.push(audio(id)).unwrap());
    }
    sent.extend(encoder.flush().unwrap());
    let mut decoder = FecDecoder::default();
    let mut ids = vec![];
    for frame in sent {
        let lost = fec_source_id(frame.frame_id) == 0 && frame.kind != MediaKind::Parity;
        if !lost {
            for frame in decoder.push(frame, now).unwrap() {
                ids.push((frame.kind as u8, frame.frame_id));
            }
        }
    }
    ids.sort_unstable();
    let expected: Vec<_> = [MediaKind::Video, MediaKind::Audio]
        .into_iter()
        .flat_map(|kind| (0..4).map(move |id| (kind as u8, id)))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(ids, expected);
    assert_eq!(decoder.recovered_frames(), 2);
}
