//! Bounded MPEG-TS H.264 PES extraction for MyGS's video stream.
use anyhow::{Result, bail};
const LIMIT: usize = 4 * 1024 * 1024;
#[derive(Debug)]
pub struct AccessUnit {
    pub data: Vec<u8>,
    pub pts_us: u64,
    pub keyframe: bool,
}
#[derive(Default)]
pub struct TsDemux {
    pending: Vec<u8>,
    pes: Vec<u8>,
    pid: Option<u16>,
    cc: Option<u8>,
    active: bool,
    fallback_pts: u64,
    /// Set for H.264 when the receiver's decoder is flagged for the SPS fix-up ([`crate::sps_patch`]).
    pub patch_sps: bool,
}
impl TsDemux {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn buffered_bytes(&self) -> usize {
        self.pending.len() + self.pes.len()
    }
    pub fn discontinuity(&mut self) {
        self.pending.clear();
        self.pes.clear();
        self.cc = None;
        self.active = false;
    }
    /// The unit as the decoder should get it: with the SPS fix-up when [`Self::patch_sps`] is set.
    pub fn fix_up<'a>(&self, unit: &'a [u8]) -> std::borrow::Cow<'a, [u8]> {
        match self
            .patch_sps
            .then(|| crate::sps_patch::patch_annexb(unit))
            .flatten()
        {
            Some(patched) => patched.into(),
            None => unit.into(),
        }
    }
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<AccessUnit>> {
        if bytes.len() > LIMIT {
            bail!("TS input chunk exceeds limit")
        }
        self.pending.extend(bytes);
        let mut at = 0;
        let mut out = Vec::new();
        while self.pending.len() - at >= 188 {
            if self.pending[at] != 0x47 {
                at += 1;
                continue;
            }
            let p = self.pending[at..at + 188].to_vec();
            at += 188;
            if p[1] & 0x80 != 0 {
                self.active = false;
                self.pes.clear();
                continue;
            }
            let pid = (((p[1] & 0x1f) as u16) << 8) | p[2] as u16;
            let start = p[1] & 0x40 != 0;
            let control = (p[3] >> 4) & 3;
            if control == 0 {
                continue;
            }
            let mut offset = 4;
            if control & 2 != 0 {
                offset = 5 + p[4] as usize;
                if offset > 188 {
                    self.active = false;
                    self.pes.clear();
                    continue;
                }
            }
            if control & 1 == 0 || offset >= 188 {
                continue;
            }
            let data = &p[offset..];
            if self.pid.is_none()
                && start
                && data.len() >= 4
                && data[..3] == [0, 0, 1]
                && (0xe0..=0xef).contains(&data[3])
            {
                self.pid = Some(pid)
            }
            if self.pid != Some(pid) {
                continue;
            }
            let cc = p[3] & 15;
            if self.cc == Some(cc) {
                continue;
            }
            if self.cc.is_some_and(|old| cc != (old + 1) & 15) {
                self.active = false;
                self.pes.clear()
            }
            self.cc = Some(cc);
            if start {
                if self.active
                    && let Some(unit) = self.finish()
                {
                    out.push(unit);
                }
                self.pes.clear();
                self.active = true;
            }
            if self.active {
                if self.pes.len() + data.len() > LIMIT {
                    self.pes.clear();
                    self.active = false;
                    bail!("PES exceeds frame limit")
                }
                self.pes.extend(data);
            }
        }
        self.pending.drain(..at);
        Ok(out)
    }
    fn finish(&mut self) -> Option<AccessUnit> {
        let p = &self.pes;
        if p.len() < 9 || p[..3] != [0, 0, 1] {
            return None;
        }
        let begin = 9 + p[8] as usize;
        if begin > p.len() {
            return None;
        }
        let pts = if p[7] & 0x80 != 0 && p.len() >= 14 {
            let t = &p[9..14];
            let ticks = (((t[0] as u64 >> 1) & 7) << 30)
                | ((t[1] as u64) << 22)
                | (((t[2] as u64 >> 1) & 127) << 15)
                | ((t[3] as u64) << 7)
                | ((t[4] as u64 >> 1) & 127);
            ticks * 1_000_000 / 90000
        } else {
            self.fallback_pts
        };
        self.fallback_pts = pts.saturating_add(16667);
        let data = self.fix_up(&p[begin..]).into_owned();
        let keyframe = data
            .windows(4)
            .any(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 5);
        if data.is_empty() {
            None
        } else {
            Some(AccessUnit {
                data,
                pts_us: pts,
                keyframe,
            })
        }
    }
}
