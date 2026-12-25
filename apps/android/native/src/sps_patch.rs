//! H.264 SPS fix-up for decoders the Android receiver's quirks table flags (`DecoderTuning.kt`):
//! `max_num_ref_frames` is lowered to 1 and a High profile SPS is marked Constrained High (no
//! B-frames), so a decoder that sizes its picture buffer from the SPS holds no frames back.
//! Written from the H.264 SPS syntax (ITU-T H.264 7.3.2.1.1). MyGS's host encodes without
//! B-frames; the reference count is not set by the host, so a stream whose P-frames reference
//! more than one frame would show artefacts on a flagged decoder. Only flagged decoders get it.

/// The access unit with every SPS before its first slice patched, or None when nothing changed.
pub fn patch_annexb(unit: &[u8]) -> Option<Vec<u8>> {
    let mut out: Option<Vec<u8>> = None;
    let mut copied = 0;
    let mut at = 0;
    while let Some(start) = next_start(unit, at) {
        let end = next_start(unit, start).map_or(unit.len(), |next| next - 3);
        // A NAL never ends in a zero byte; trailing zeros belong to the next start code.
        let mut end = end;
        while end > start && unit[end - 1] == 0 {
            end -= 1;
        }
        at = start;
        let Some(&header) = unit.get(start) else {
            break;
        };
        match header & 0x1f {
            // The SPS rides in front of the slices; scanning the slice data would be wasted work.
            1..=5 => break,
            7 => {
                if let Some((patched, ..)) =
                    rewrite(&unit[start..end]).filter(|(p, ..)| p[..] != unit[start..end])
                {
                    let buffer = out.get_or_insert_with(|| Vec::with_capacity(unit.len() + 4));
                    buffer.extend_from_slice(&unit[copied..start]);
                    buffer.extend_from_slice(&patched);
                    copied = end;
                }
            }
            _ => {}
        }
    }
    let mut out = out?;
    out.extend_from_slice(&unit[copied..]);
    Some(out)
}

/// Index of the first NAL byte after the next `00 00 01` at or after `from`.
fn next_start(data: &[u8], from: usize) -> Option<usize> {
    data.get(from..)?
        .windows(3)
        .position(|w| w == [0, 0, 1])
        .map(|p| from + p + 3)
}

/// The SPS NAL with the fix-up applied, plus its original constraint flags and reference count.
fn rewrite(nal: &[u8]) -> Option<(Vec<u8>, u8, u32)> {
    let rbsp = unescape(nal.get(1..)?);
    // The rbsp stop bit: everything before it after the reference count is copied as it is.
    let last = rbsp.iter().rposition(|&b| b != 0)?;
    let stop = last * 8 + 7 - rbsp[last].trailing_zeros() as usize;
    let mut c = Copy {
        r: Reader {
            data: &rbsp,
            pos: 0,
        },
        w: Writer::default(),
    };
    let profile = c.r.bits(8)?;
    let constraints = c.r.bits(8)? as u8;
    c.w.bits(profile, 8);
    c.w.bits(
        u32::from(if profile == 100 {
            constraints | 0x0c
        } else {
            constraints
        }),
        8,
    );
    c.bits(8)?; // level_idc
    c.ue()?; // seq_parameter_set_id
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile) {
        let chroma = c.ue()?;
        if chroma == 3 {
            c.bits(1)?;
        }
        c.ue()?;
        c.ue()?;
        c.bits(1)?;
        if c.bits(1)? == 1 {
            for list in 0..if chroma == 3 { 12 } else { 8 } {
                if c.bits(1)? == 1 {
                    let (mut last, mut next) = (8i64, 8i64);
                    for _ in 0..if list < 6 { 16 } else { 64 } {
                        if next != 0 {
                            next = (last + c.se()? + 256) % 256;
                        }
                        if next != 0 {
                            last = next;
                        }
                    }
                }
            }
        }
    }
    c.ue()?; // log2_max_frame_num_minus4
    match c.ue()? {
        0 => {
            c.ue()?;
        }
        1 => {
            c.bits(1)?;
            c.se()?;
            c.se()?;
            for _ in 0..c.ue()? {
                c.se()?;
            }
        }
        _ => {}
    }
    let refs = c.r.ue()?;
    c.w.ue(refs.min(1));
    while c.r.pos < stop {
        c.bits(1)?;
    }
    c.w.bits(1, 1);
    while c.w.used != 0 {
        c.w.bits(0, 1);
    }
    let mut out = vec![nal[0]];
    escape(&c.w.out, &mut out);
    Some((out, constraints, refs))
}

fn unescape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0;
    for &b in data {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

fn escape(data: &[u8], out: &mut Vec<u8>) {
    let mut zeros = 0;
    for &b in data {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}
impl Reader<'_> {
    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            let byte = *self.data.get(self.pos / 8)?;
            v = (v << 1) | u32::from((byte >> (7 - self.pos % 8)) & 1);
            self.pos += 1;
        }
        Some(v)
    }
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bits(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some(((1u64 << zeros) - 1 + u64::from(self.bits(zeros)?)) as u32)
    }
}

#[derive(Default)]
struct Writer {
    out: Vec<u8>,
    used: u32,
}
impl Writer {
    fn bits(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            if self.used == 0 {
                self.out.push(0);
            }
            *self.out.last_mut().unwrap() |= (((v >> i) & 1) as u8) << (7 - self.used);
            self.used = (self.used + 1) % 8;
        }
    }
    fn ue(&mut self, v: u32) {
        let coded = u64::from(v) + 1;
        let len = 64 - coded.leading_zeros();
        self.bits(0, len - 1);
        for i in (0..len).rev() {
            self.bits(((coded >> i) & 1) as u32, 1);
        }
    }
}

/// Reads a field and writes it back unchanged.
struct Copy<'a> {
    r: Reader<'a>,
    w: Writer,
}
impl Copy<'_> {
    fn bits(&mut self, n: u32) -> Option<u32> {
        let v = self.r.bits(n)?;
        self.w.bits(v, n);
        Some(v)
    }
    fn ue(&mut self) -> Option<u32> {
        let v = self.r.ue()?;
        self.w.ue(v);
        Some(v)
    }
    fn se(&mut self) -> Option<i64> {
        let k = i64::from(self.ue()?);
        Some(if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A libx264 High profile 1280x720 SPS with four reference frames and two emulation
    /// prevention bytes.
    const SPS: [u8; 26] = [
        0x67, 0x64, 0x00, 0x20, 0xac, 0xd9, 0x40, 0x50, 0x05, 0xbb, 0x01, 0x10, 0x00, 0x00, 0x03,
        0x00, 0x10, 0x00, 0x00, 0x03, 0x07, 0x80, 0xf1, 0x83, 0x19, 0x60,
    ];

    #[test]
    fn sps_patch_round_trips_fixture_bytes() {
        let (patched, constraints, refs) = rewrite(&SPS).unwrap();
        assert_eq!((constraints, refs), (0, 4));
        assert_eq!(&patched[..3], &[0x67, 0x64, 0x0c]);
        // Read back: Constrained High with one reference, and a second pass is bit exact, so
        // every field after the reference count (size, VUI, the escapes) survived.
        let (again, constraints, refs) = rewrite(&patched).unwrap();
        assert_eq!((constraints, refs), (0x0c, 1));
        assert_eq!(again, patched);
    }

    #[test]
    fn access_unit_patch_replaces_only_the_sps() {
        let mut unit = vec![0, 0, 0, 1];
        unit.extend(SPS);
        unit.extend([
            0, 0, 0, 1, 0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0, 0, 0, 1, 0x65, 0x88, 0x84,
        ]);
        let patched = patch_annexb(&unit).unwrap();
        let (sps, ..) = rewrite(&SPS).unwrap();
        assert_eq!(&patched[4..4 + sps.len()], &sps[..]);
        assert_eq!(&patched[4 + sps.len()..], &unit[4 + SPS.len()..]);
        assert_eq!(patch_annexb(&patched), None);
        // No SPS, or only a slice: left alone.
        assert_eq!(
            patch_annexb(&[0, 0, 1, 0x41, 0x9a, 0x00, 0x00, 0x00, 0x01, 0x67]),
            None
        );
    }
}
