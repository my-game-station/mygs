//! every recorded sample through the transport (shards, FEC, datagrams,
//! reassembly), the recovery gate of its codec and the software decoder MyGS picks.
use mss_media::VideoCodec;
use mss_player::DecoderChoice;
use mss_player::codec_self_test::{FRAMES, RESTARTS, SAMPLES, Sample, decode, decoders};
use mss_transport::h264_recovery::VideoRecovery;
use mss_transport::hevc_recovery::KeyframeGate;
use mss_transport::*;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::time::Instant;

const EPOCH: u64 = 7;
const MTU: usize = 1200;

#[derive(Clone, Copy, Debug)]
enum Scheme {
    Xor,
    ReedSolomon,
}

/// Send the units as the host does and receive them as the client does, dropping every
/// shard `lose(unit, shard id)` names. Returns the units that reassembled, by unit index.
fn carry(
    units: &[&[u8]],
    scheme: Scheme,
    lose: impl Fn(usize, &MediaFrame) -> bool,
) -> (BTreeMap<u64, Vec<u8>>, usize, u64) {
    let (mut shards, mut fec) = match scheme {
        Scheme::Xor => (AccessUnitEncoder::default(), FecEncoder::default()),
        Scheme::ReedSolomon => (
            AccessUnitEncoder::with_adaptive_fec(),
            FecEncoder::reed_solomon(4),
        ),
    };
    let mut datagrams = Vec::new();
    let mut lost = 0;
    for (index, unit) in units.iter().enumerate() {
        let pts = index as u64 * 1_000_000_000 / 60;
        let mut frames = Vec::new();
        for shard in shards.encode(EPOCH, pts, unit).unwrap() {
            frames.extend(fec.push(shard).unwrap());
        }
        frames.extend(fec.flush().unwrap());
        for frame in frames {
            if lose(index, &frame) {
                lost += 1;
                continue;
            }
            datagrams.extend(
                match frame.pts_ns {
                    Some(pts) => fragment_timed(
                        frame.kind,
                        frame.epoch,
                        frame.frame_id,
                        pts,
                        &frame.payload,
                        MTU,
                    ),
                    None => {
                        fragment_epoch(frame.kind, frame.epoch, frame.frame_id, &frame.payload, MTU)
                    }
                }
                .unwrap(),
            );
        }
    }
    let now = Instant::now();
    let (mut datagram, mut repair, mut assemble) = (
        Reassembler::default(),
        FecDecoder::default(),
        AccessUnitReassembler::default(),
    );
    let mut out = BTreeMap::new();
    for packet in datagrams {
        assert!(packet.len() <= MTU);
        let Some(frame) = datagram.push(&packet, now).unwrap() else {
            continue;
        };
        for shard in repair.push(frame, now).unwrap() {
            if let Some(unit) = assemble.push(shard, now).unwrap() {
                assert_eq!(unit.epoch, EPOCH);
                out.insert(unit.frame_id, unit.payload);
            }
        }
    }
    (out, lost, repair.recovered_frames())
}

/// The client's loss gate for the codec: H.264 restores parameter sets on an IDR, HEVC
/// and AV1 wait for a self-contained restart picture.
enum Gate {
    H264(VideoRecovery),
    Keyframe(KeyframeGate),
}
impl Gate {
    fn new(codec: VideoCodec) -> Self {
        match codec {
            VideoCodec::H264 => Self::H264(VideoRecovery::default()),
            VideoCodec::Hevc => Self::Keyframe(KeyframeGate::hevc()),
            VideoCodec::Av1 => Self::Keyframe(KeyframeGate::av1()),
        }
    }
    fn discontinuity(&mut self) {
        match self {
            Self::H264(gate) => gate.discontinuity(),
            Self::Keyframe(gate) => gate.discontinuity(),
        }
    }
    fn accept(&mut self, unit: &[u8]) -> Option<Vec<u8>> {
        match self {
            Self::H264(gate) => gate.accept(unit).map(Cow::into_owned),
            Self::Keyframe(gate) => gate.accept(unit).then(|| unit.to_vec()),
        }
    }
}

fn software(sample: &Sample) -> &'static str {
    decoders(sample.codec, DecoderChoice::Software)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{}: no software decoder installed", sample.name))
}

#[test]
fn every_sample_survives_one_lost_shard_per_fec_group_and_decodes_in_software() {
    for sample in &SAMPLES {
        let units = sample.units().unwrap();
        for scheme in [Scheme::Xor, Scheme::ReedSolomon] {
            let lose = |_, f: &MediaFrame| {
                f.kind == MediaKind::Video && fec_source_id(f.frame_id).is_multiple_of(4)
            };
            let (out, lost, repaired) = carry(&units, scheme, lose);
            let what = format!("{} {scheme:?}", sample.name);
            assert!(
                lost >= FRAMES && repaired == lost as u64,
                "{what}: {lost} {repaired}"
            );
            assert_eq!(out.len(), FRAMES, "{what}");
            for (index, unit) in units.iter().enumerate() {
                assert_eq!(out[&(index as u64)], *unit, "{what} unit {index}");
            }
            let received: Vec<_> = out.into_values().collect();
            let decoder = software(sample);
            let pictures = decode(sample, &received, Some(decoder)).unwrap();
            assert_eq!(pictures, FRAMES, "{what} with {decoder}");
        }
    }
}

#[test]
fn restart_pictures_are_where_the_samples_put_them() {
    for sample in &SAMPLES {
        for (index, unit) in sample.units().unwrap().iter().enumerate() {
            let mut gate = Gate::new(sample.codec);
            gate.discontinuity();
            let restart = gate.accept(unit).is_some();
            assert_eq!(
                restart,
                RESTARTS.contains(&index),
                "{} {index}",
                sample.name
            );
        }
    }
}

#[test]
fn a_lost_unit_gates_until_the_next_restart_and_the_decoder_resumes() {
    const LOST: usize = 3;
    for sample in &SAMPLES {
        let units = sample.units().unwrap();
        let (out, _, _) = carry(&units, Scheme::Xor, |index, _| index == LOST);
        assert!(!out.contains_key(&(LOST as u64)), "{}", sample.name);
        let mut gate = Gate::new(sample.codec);
        let (mut passed, mut next) = (Vec::new(), 0);
        for (id, unit) in out {
            if id != next {
                gate.discontinuity();
            }
            next = id + 1;
            if let Some(unit) = gate.accept(&unit) {
                passed.push((id as usize, unit));
            }
        }
        let ids: Vec<_> = passed.iter().map(|(id, _)| *id).collect();
        let expected: Vec<_> = (0..LOST).chain(RESTARTS[1]..FRAMES).collect();
        assert_eq!(ids, expected, "{}", sample.name);
        let units: Vec<_> = passed.into_iter().map(|(_, unit)| unit).collect();
        let decoder = software(sample);
        let pictures = decode(sample, &units, Some(decoder)).unwrap();
        assert_eq!(pictures, units.len(), "{} with {decoder}", sample.name);
    }
}
