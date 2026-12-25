//! Independent H264 reference-chain recovery. No transport PTS are synthesized.
use std::{borrow::Cow, collections::BTreeMap};
const LIMIT: usize = 4 * 1024 * 1024;

pub(crate) fn nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        // Neither start code can begin at i, i + 1 or i + 2.
        if data[i + 2] > 1 {
            i += 3;
            continue;
        }
        let prefix = if data[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if data[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        starts.push((i, i + prefix));
        i += prefix;
    }
    starts
        .iter()
        .enumerate()
        .filter_map(|(i, &(_, begin))| {
            let end = starts.get(i + 1).map_or(data.len(), |&(at, _)| at);
            (begin < end).then_some(&data[begin..end])
        })
        .collect()
}
/// Exact preflight for the entire output, including every AnnexB start code.
/// No output allocation/copy is allowed until this checked pass succeeds.
fn annex_b_size<'a>(units: impl IntoIterator<Item = &'a [u8]>) -> Option<usize> {
    units.into_iter().try_fold(0usize, |size, nal| {
        size.checked_add(4)?
            .checked_add(nal.len())
            .filter(|&size| size <= LIMIT)
    })
}
fn restore_annex_b<'a>(units: impl Iterator<Item = &'a [u8]> + Clone) -> Option<Vec<u8>> {
    let size = annex_b_size(units.clone())?;
    let mut out = Vec::with_capacity(size);
    for nal in units {
        out.extend([0, 0, 0, 1]);
        out.extend(nal);
    }
    debug_assert_eq!(out.len(), size);
    Some(out)
}
struct Bits<'a> {
    bytes: &'a [u8],
    byte: usize,
    bit: u8,
    zeros: u8,
    current: u8,
}
impl<'a> Bits<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            byte: 0,
            bit: 0,
            zeros: 0,
            current: 0,
        }
    }
    fn bit(&mut self) -> Option<u32> {
        if self.bit == 0 {
            let mut byte = *self.bytes.get(self.byte)?;
            self.byte += 1;
            if self.zeros >= 2 && byte == 3 {
                byte = *self.bytes.get(self.byte)?;
                self.byte += 1;
                self.zeros = 0;
            }
            self.zeros = if byte == 0 {
                self.zeros.saturating_add(1)
            } else {
                0
            };
            self.current = byte;
        }
        let value = (self.current >> (7 - self.bit)) & 1;
        self.bit = (self.bit + 1) % 8;
        Some(value as u32)
    }
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let mut value = 1u32;
        for _ in 0..zeros {
            value = value.checked_mul(2)?.checked_add(self.bit()?)?;
        }
        value.checked_sub(1)
    }
}
#[derive(Default)]
pub struct VideoRecovery {
    ready: bool,
    sps: BTreeMap<u32, Vec<u8>>,
    pps: BTreeMap<u32, (u32, Vec<u8>)>,
    bytes: usize,
    pub gated: u64,
    pub recovered: u64,
}
impl VideoRecovery {
    pub fn ready(&self) -> bool {
        self.ready
    }
    pub fn discontinuity(&mut self) {
        self.ready = false;
    }
    /// The host named the next unit a recovery point that references only pictures the
    /// decoder still holds (reference invalidation): it restarts the chain without an IDR.
    pub fn resume(&mut self) {
        if !self.ready {
            self.recovered += 1;
        }
        self.ready = true;
    }
    /// After loss, only an IDR referencing known PPS/SPS can restart the chain.
    /// Keep parameter sets across loss, but the attachment resets the whole gate.
    /// The unit is borrowed when it passes unchanged, owned when parameter sets were restored.
    pub fn accept<'a>(&mut self, data: &'a [u8]) -> Option<Cow<'a, [u8]>> {
        let units = nals(data);
        let mut slices = Vec::new();
        let mut present_sps = std::collections::BTreeSet::new();
        let mut present_pps = std::collections::BTreeSet::new();
        let mut invalid = units.is_empty() || data.len() > LIMIT;
        for nal in &units {
            if nal[0] & 0x80 != 0 {
                invalid = true;
                continue;
            }
            match nal[0] & 31 {
                7 => {
                    let id = nal
                        .get(4..)
                        .and_then(|v| Bits::new(v).ue())
                        .filter(|&id| id < 32);
                    if let Some(id) = id {
                        present_sps.insert(id);
                        let old = self.sps.get(&id).map_or(0, Vec::len);
                        if self.bytes - old + nal.len() <= LIMIT {
                            self.bytes = self.bytes - old + nal.len();
                            self.sps.insert(id, nal.to_vec());
                        } else {
                            invalid = true;
                        }
                    } else {
                        invalid = true;
                    }
                }
                8 => {
                    let mut bits = Bits::new(&nal[1..]);
                    let ids = bits
                        .ue()
                        .zip(bits.ue())
                        .filter(|&(pps, sps)| pps < 256 && sps < 32);
                    if let Some((id, sps)) = ids {
                        present_pps.insert(id);
                        let old = self.pps.get(&id).map_or(0, |(_, bytes)| bytes.len());
                        if self.bytes - old + nal.len() <= LIMIT {
                            self.bytes = self.bytes - old + nal.len();
                            self.pps.insert(id, (sps, nal.to_vec()));
                        } else {
                            invalid = true;
                        }
                    } else {
                        invalid = true;
                    }
                }
                1 | 5 => {
                    let mut bits = Bits::new(&nal[1..]);
                    let pps = bits.ue().and_then(|_| bits.ue()).and_then(|_| bits.ue());
                    if let Some(id) = pps {
                        slices.push((nal[0] & 31 == 5, id));
                    } else {
                        invalid = true;
                    }
                }
                2..=4 => invalid = true, // Data partitioning is not negotiated.
                _ => (),
            }
        }
        let known = slices.iter().all(|(_, id)| {
            self.pps
                .get(id)
                .is_some_and(|(sps, _)| self.sps.contains_key(sps))
        });
        let mixed = slices.iter().any(|(idr, _)| *idr) && slices.iter().any(|(idr, _)| !idr);
        if invalid || !known || mixed {
            self.ready = false;
            self.gated += 1;
            return None;
        }
        let idr = !slices.is_empty() && slices.iter().all(|(idr, _)| *idr);
        if self.ready && !idr {
            return Some(Cow::Borrowed(data));
        }
        if !idr {
            self.gated += 1;
            return None;
        }
        let ids = slices
            .iter()
            .map(|(_, id)| *id)
            .collect::<std::collections::BTreeSet<_>>();
        let complete = ids
            .iter()
            .all(|id| present_pps.contains(id) && present_sps.contains(&self.pps[id].0));
        let out = if complete {
            Cow::Borrowed(data)
        } else {
            // Restore only at IDRs. Preserve AUD as the first NAL of the AU.
            let aud = units.first().filter(|nal| nal[0] & 31 == 9);
            // Different PPS IDs can reference the same large SPS. Restore it
            // once, and preflight all headers/payloads before allocating output.
            let sps_ids = ids
                .iter()
                .map(|id| self.pps[id].0)
                .collect::<std::collections::BTreeSet<_>>();
            let sps = &self.sps;
            let pps = &self.pps;
            let restored = aud
                .into_iter()
                .copied()
                .chain(sps_ids.iter().map(|id| sps[id].as_slice()))
                .chain(ids.iter().map(|id| pps[id].1.as_slice()))
                .chain(units.iter().skip(usize::from(aud.is_some())).copied());
            let Some(out) = restore_annex_b(restored) else {
                self.ready = false;
                self.gated += 1;
                return None;
            };
            Cow::Owned(out)
        };
        if !self.ready {
            self.recovered += 1;
        }
        self.ready = true;
        Some(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    // Minimal valid parameter IDs and slice headers, not a decode fixture.
    const IDR: &[u8] = &[
        0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
    ];
    const P: &[u8] = &[0, 0, 1, 0x41, 0xe0];
    fn next(seed: &mut u32) -> u32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *seed >> 16
    }
    /// Every start code found by looking at each byte in turn.
    fn reference_nals(data: &[u8]) -> Vec<&[u8]> {
        let mut out = Vec::new();
        let (mut i, mut begin) = (0, None);
        while i < data.len() {
            let prefix = match &data[i..] {
                [0, 0, 0, 1, ..] => 4,
                [0, 0, 1, ..] => 3,
                _ => {
                    i += 1;
                    continue;
                }
            };
            out.extend(begin.map(|begin| &data[begin..i]));
            i += prefix;
            begin = Some(i);
        }
        out.extend(begin.map(|begin| &data[begin..]));
        out.retain(|nal| !nal.is_empty());
        out
    }
    #[test]
    fn the_stride_finds_the_same_units_as_a_byte_scan() {
        let (_, slices) = shared_sps_fixture(8);
        for data in [IDR, P, &slices[..], &[], &[0, 0, 1], &[0, 0, 0, 1]] {
            assert_eq!(nals(data), reference_nals(data));
        }
        let mut seed = 1;
        for _ in 0..20_000 {
            let len = next(&mut seed) as usize % 40;
            let data: Vec<u8> = (0..len)
                .map(|_| [0, 0, 0, 0, 1, 1, 2, 0xff][next(&mut seed) as usize % 8])
                .collect();
            assert_eq!(nals(&data), reference_nals(&data), "{data:?}");
        }
    }
    #[test]
    #[ignore = "timing"]
    fn time_accept_on_a_100_kb_p_frame() {
        let mut gate = VideoRecovery::default();
        gate.accept(IDR).unwrap();
        let mut seed = 1;
        let mut frame = P.to_vec();
        frame.extend((P.len()..100_000).map(|_| next(&mut seed) as u8 | 1));
        let start = std::time::Instant::now();
        for _ in 0..10_000 {
            let out = gate.accept(std::hint::black_box(&frame));
            assert!(std::hint::black_box(out).is_some());
        }
        let time = start.elapsed();
        println!("10,000 accepts: {time:?}, {:?} each", time / 10_000);
    }
    #[test]
    fn lost_reference_waits_for_known_idr_and_restores_cached_parameters() {
        let mut gate = VideoRecovery::default();
        assert!(gate.accept(P).is_none());
        assert!(gate.accept(IDR).is_some());
        assert!(gate.accept(P).is_some());
        gate.discontinuity();
        assert!(gate.accept(P).is_none());
        let recovery = gate.accept(&[0, 0, 1, 0x65, 0xb8]).unwrap();
        assert_eq!(
            nals(&recovery)
                .iter()
                .map(|n| n[0] & 31)
                .collect::<Vec<_>>(),
            [7, 8, 5]
        );
        assert!(gate.accept(P).is_some());
        assert_eq!(gate.recovered, 2);
        assert_eq!(gate.gated, 2);
    }
    #[test]
    fn a_named_recovery_point_resumes_without_an_idr() {
        let mut gate = VideoRecovery::default();
        gate.accept(IDR).unwrap();
        gate.discontinuity();
        assert!(gate.accept(P).is_none());
        gate.resume();
        assert!(gate.accept(P).is_some());
        assert_eq!((gate.recovered, gate.gated), (2, 1));
        // Unknown parameter sets still close the gate.
        assert!(gate.accept(&[0, 0, 1, 0x41, 0xb4]).is_none());
    }
    #[test]
    fn idr_without_matching_parameter_ids_cannot_resume() {
        let mut gate = VideoRecovery::default();
        gate.accept(IDR).unwrap();
        gate.discontinuity();
        assert!(gate.accept(&[0, 0, 1, 0x65, 0xb4]).is_none()); // PPS1, only PPS0 is known.
        assert!(gate.accept(P).is_none());
        assert!(
            VideoRecovery::default()
                .accept(&[0, 0, 1, 0x65, 0xb8])
                .is_none()
        );
    }
    #[test]
    fn restores_parameters_after_aud_and_rejects_mixed_or_oversized_aus() {
        let mut gate = VideoRecovery::default();
        gate.accept(IDR).unwrap();
        gate.discontinuity();
        let out = gate
            .accept(&[0, 0, 1, 9, 0xf0, 0, 0, 1, 0x65, 0xb8])
            .unwrap();
        assert_eq!(
            nals(&out).iter().map(|n| n[0] & 31).collect::<Vec<_>>(),
            [9, 7, 8, 5]
        );
        let mut mixed = IDR.to_vec();
        mixed.extend(P);
        assert!(gate.accept(&mixed).is_none());
        assert!(!gate.ready());
        gate.accept(IDR).unwrap();
        let mut huge = IDR.to_vec();
        huge.resize(LIMIT + 1, 0);
        assert!(gate.accept(&huge).is_none());
        assert!(!gate.ready());
        let mut escaped = Bits::new(&[0, 0, 3, 1]);
        let mut plain = Bits::new(&[0, 0, 1]);
        for _ in 0..24 {
            assert_eq!(escaped.bit(), plain.bit());
        }
    }
    fn ue(value: u32) -> String {
        let digits = format!("{:b}", value + 1);
        "0".repeat(digits.len() - 1) + &digits
    }
    fn rbsp(mut bits: String) -> Vec<u8> {
        bits.push('1');
        while !bits.len().is_multiple_of(8) {
            bits.push('0');
        }
        bits.as_bytes()
            .chunks(8)
            .map(|chunk| {
                chunk
                    .iter()
                    .fold(0, |value, bit| (value << 1) | (bit - b'0'))
            })
            .collect()
    }
    fn append_nal(out: &mut Vec<u8>, header: u8, body: &[u8]) {
        out.extend([0, 0, 0, 1, header]);
        out.extend(body);
    }
    fn shared_sps_fixture(pps_count: u32) -> (VideoRecovery, Vec<u8>) {
        let mut gate = VideoRecovery::default();
        let mut parameters = Vec::new();
        append_nal(&mut parameters, 0x67, &[66, 0, 30, 0x80]);
        parameters.resize(1024 * 1024, 0);
        let mut idr = Vec::new();
        for pps in 0..pps_count {
            append_nal(&mut parameters, 0x68, &rbsp(ue(pps) + &ue(0)));
            append_nal(&mut idr, 0x65, &rbsp(ue(0) + &ue(2) + &ue(pps)));
        }
        assert!(gate.accept(&parameters).is_none());
        (gate, idr)
    }
    #[test]
    fn many_pps_restore_a_shared_large_sps_once_with_exact_bounded_size() {
        for pps_count in [8, 256] {
            let (mut gate, idr) = shared_sps_fixture(pps_count);
            let expected = 4
                + gate.sps[&0].len()
                + gate
                    .pps
                    .values()
                    .map(|(_, nal)| 4 + nal.len())
                    .sum::<usize>()
                + idr.len();
            let out = gate
                .accept(&idr)
                .expect("shared SPS restoration must not amplify the SPS");
            let units = nals(&out);
            assert_eq!(units.iter().filter(|nal| nal[0] & 31 == 7).count(), 1);
            assert_eq!(
                units.iter().filter(|nal| nal[0] & 31 == 8).count(),
                pps_count as usize
            );
            assert_eq!(
                units.iter().filter(|nal| nal[0] & 31 == 5).count(),
                pps_count as usize
            );
            assert_eq!(out.len(), expected);
            assert!(out.len() <= LIMIT);
        }
    }
    #[test]
    fn oversized_restoration_is_rejected_by_exact_preflight_before_output_allocation() {
        let (mut gate, mut idr) = shared_sps_fixture(256);
        idr.resize(LIMIT - 512 * 1024, 0);
        assert!(idr.len() <= LIMIT);
        assert!(gate.bytes <= LIMIT);
        // Each independently bounded input/cache is valid for the gate, but
        // their restored combination exceeds LIMIT. The shared production
        // preflight must reject it before restore_annex_b allocates output.
        let sps = &gate.sps[&0][..];
        let restored = std::iter::once(sps)
            .chain(gate.pps.values().map(|(_, nal)| nal.as_slice()))
            .chain(nals(&idr));
        assert_eq!(annex_b_size(restored.clone()), None);
        assert!(restore_annex_b(restored).is_none());
        assert!(gate.accept(&idr).is_none());
        assert!(!gate.ready());
        assert_eq!(gate.recovered, 0);
        // Start-code overhead is part of the bound, even at its exact edge.
        let edge = vec![0; LIMIT - 4];
        assert_eq!(annex_b_size(std::iter::once(edge.as_slice())), Some(LIMIT));
        assert_eq!(annex_b_size([edge.as_slice(), &[9]]), None);
    }
    /// a receiver that asked for slices gets several slice NALs per access unit.
    #[test]
    fn multi_slice_frames_pass_gate_and_restore_like_one_slice() {
        let au = |nal_type: u8, slice_type: u32, parameters: bool| {
            let mut out = Vec::new();
            if parameters {
                append_nal(&mut out, 0x67, &[66, 0, 30, 0x80]);
                append_nal(&mut out, 0x68, &rbsp(ue(0) + &ue(0)));
            }
            for first_mb in [0, 30, 60, 90] {
                let header = if nal_type == 5 { 0x65 } else { 0x41 };
                append_nal(
                    &mut out,
                    header,
                    &rbsp(ue(first_mb) + &ue(slice_type) + &ue(0)),
                );
            }
            out
        };
        let (idr, p) = (au(5, 7, true), au(1, 5, false));
        let mut gate = VideoRecovery::default();
        for unit in [&idr, &p] {
            assert!(
                matches!(gate.accept(unit), Some(Cow::Borrowed(out)) if out == unit.as_slice())
            );
        }
        gate.discontinuity();
        assert!(gate.accept(&p).is_none());
        // A four-slice IDR without its parameter sets gets them back once, before every slice.
        let bare = au(5, 7, false);
        let out = gate.accept(&bare).unwrap();
        assert!(matches!(out, Cow::Owned(_)));
        assert_eq!(
            nals(&out).iter().map(|n| n[0] & 31).collect::<Vec<_>>(),
            [7, 8, 5, 5, 5, 5]
        );
        assert!(gate.accept(&p).is_some());
        // One slice of another type in the same unit is still a mixed unit.
        let mut mixed = idr.clone();
        append_nal(&mut mixed, 0x41, &rbsp(ue(120) + &ue(5) + &ue(0)));
        assert!(gate.accept(&mixed).is_none());
        assert_eq!((gate.recovered, gate.gated), (2, 2));
    }
}
