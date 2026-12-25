//! HEVC restart detection, and the keyframe gate HEVC and AV1 share after loss.
//! The decoder is flushed on loss, so only a self-contained random access picture may restart it.

/// True when an Annex B access unit carries VPS, SPS, PPS and only IRAP slices.
pub fn is_restart(data: &[u8]) -> bool {
    let mut seen = [false; 4];
    for nal in crate::h264_recovery::nals(data) {
        if nal.len() < 2 || nal[0] & 0x80 != 0 {
            continue;
        }
        match (nal[0] >> 1) & 0x3f {
            32 => seen[0] = true,
            33 => seen[1] = true,
            34 => seen[2] = true,
            16..=21 => seen[3] = true,
            // A non-IRAP slice in the same unit still references lost pictures.
            0..=15 | 22..=31 => return false,
            _ => {}
        }
    }
    seen.iter().all(|s| *s)
}

/// After a discontinuity, drops every unit until `restart` accepts one, then passes all.
pub struct KeyframeGate {
    restart: fn(&[u8]) -> bool,
    ready: bool,
    pub gated: u64,
    pub recovered: u64,
}
impl KeyframeGate {
    pub fn new(restart: fn(&[u8]) -> bool) -> Self {
        Self {
            restart,
            ready: false,
            gated: 0,
            recovered: 0,
        }
    }
    pub fn hevc() -> Self {
        Self::new(is_restart)
    }
    pub fn av1() -> Self {
        Self::new(crate::av1_recovery::is_restart)
    }
    pub fn ready(&self) -> bool {
        self.ready
    }
    pub fn discontinuity(&mut self) {
        self.ready = false;
    }
    /// The host named the next unit a recovery point (reference invalidation): pass again
    /// without a restart picture.
    pub fn resume(&mut self) {
        if !self.ready {
            self.recovered += 1;
        }
        self.ready = true;
    }
    /// True when the unit may reach the decoder.
    pub fn accept(&mut self, data: &[u8]) -> bool {
        if !self.ready {
            if !(self.restart)(data) {
                self.gated += 1;
                return false;
            }
            self.ready = true;
            self.recovered += 1;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(types: &[u8]) -> Vec<u8> {
        types
            .iter()
            .flat_map(|t| [0, 0, 0, 1, t << 1, 1, 0xaa])
            .collect()
    }

    #[test]
    fn restart_needs_parameter_sets_and_only_irap_slices() {
        assert!(is_restart(&units(&[35, 32, 33, 34, 19])));
        assert!(is_restart(&units(&[32, 33, 34, 21])));
        assert!(!is_restart(&units(&[19])), "no parameter sets");
        assert!(!is_restart(&units(&[32, 33, 34, 1])), "trailing picture");
        assert!(!is_restart(&units(&[32, 33, 34, 19, 1])), "mixed slices");
        assert!(!is_restart(&[]));
    }

    #[test]
    fn x265_fixture_restarts_only_at_its_irap_access_units() {
        // libx265 16x16, keyint 2, AUD, repeated headers: IDR, P, CRA, P.
        let stream = include_bytes!("../tests/fixtures/hevc_key_every_2.h265");
        let aud = |i: usize| stream[i..].starts_with(&[0, 0, 0, 1, 35 << 1]);
        let mut starts = (0..stream.len()).filter(|&i| aud(i)).collect::<Vec<_>>();
        assert_eq!(starts.len(), 4);
        starts.push(stream.len());
        let restarts = starts
            .windows(2)
            .map(|w| is_restart(&stream[w[0]..w[1]]))
            .collect::<Vec<_>>();
        assert_eq!(restarts, [true, false, true, false]);
    }

    #[test]
    fn gate_drops_until_a_restart_after_each_discontinuity() {
        let mut gate = KeyframeGate::hevc();
        let p = units(&[1]);
        let key = units(&[32, 33, 34, 19]);
        assert!(!gate.accept(&p));
        assert!(gate.accept(&key));
        assert!(gate.accept(&p));
        gate.discontinuity();
        assert!(!gate.ready());
        assert!(!gate.accept(&p));
        assert!(
            !gate.accept(&units(&[20])),
            "the sets must come with the IRAP"
        );
        assert!(gate.accept(&key));
        assert_eq!((gate.gated, gate.recovered), (3, 2));
    }

    #[test]
    fn a_named_recovery_point_resumes_without_a_restart_picture() {
        for mut gate in [KeyframeGate::hevc(), KeyframeGate::av1()] {
            assert!(!gate.accept(&units(&[1])));
            gate.resume();
            assert!(gate.ready());
            assert!(gate.accept(&units(&[1])));
            assert_eq!((gate.gated, gate.recovered), (1, 1));
        }
    }
}
