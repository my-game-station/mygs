//! HDR10 static metadata (SMPTE ST 2086 mastering display and CTA-861.3 content light)
//! for the stream setup reply, HEVC SEI and AV1 metadata OBUs.
use crate::VideoCodec;
use serde::{Deserialize, Serialize};

/// Units follow HEVC SEI and Android `KEY_HDR_STATIC_INFO`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HdrMetadata {
    /// Red, green and blue chromaticity (x, y) in 0.00002 steps.
    pub primaries: [[u16; 2]; 3],
    /// White point (x, y) in 0.00002 steps.
    pub white_point: [u16; 2],
    /// Mastering display peak and minimum luminance in 0.0001 cd/m2 steps.
    pub max_luminance: u32,
    pub min_luminance: u32,
    /// MaxCLL and MaxFALL in cd/m2.
    pub max_cll: u16,
    pub max_fall: u16,
}

impl HdrMetadata {
    /// The host's values while Gamescope's headless HDR output reports none: a BT.2020 D65
    /// 1000 cd/m2 mastering display (0.005 minimum) with MaxCLL 1000 and MaxFALL 400.
    pub const DEFAULT: Self = Self {
        primaries: [[35400, 14600], [8500, 39850], [6550, 2300]],
        white_point: [15635, 16450],
        max_luminance: 10_000_000,
        min_luminance: 50,
        max_cll: 1000,
        max_fall: 400,
    };

    /// One Annex B prefix SEI NAL with mastering display (137) and content light (144).
    pub fn hevc_sei(&self) -> Vec<u8> {
        let mut rbsp = vec![0x4e, 0x01, 137, 24];
        let [red, green, blue] = self.primaries;
        for [x, y] in [green, blue, red, self.white_point] {
            rbsp.extend(x.to_be_bytes());
            rbsp.extend(y.to_be_bytes());
        }
        rbsp.extend(self.max_luminance.to_be_bytes());
        rbsp.extend(self.min_luminance.to_be_bytes());
        rbsp.extend([144, 4]);
        rbsp.extend(self.max_cll.to_be_bytes());
        rbsp.extend(self.max_fall.to_be_bytes());
        rbsp.push(0x80);
        let mut nal = vec![0, 0, 0, 1];
        let mut zeros = 0;
        for byte in rbsp {
            if zeros >= 2 && byte <= 3 {
                nal.push(3);
                zeros = 0;
            }
            zeros = if byte == 0 { zeros + 1 } else { 0 };
            nal.push(byte);
        }
        nal
    }

    /// Two AV1 metadata OBUs with size fields: HDR_CLL (1) then HDR_MDCV (2).
    pub fn av1_obus(&self) -> Vec<u8> {
        let mut cll = vec![1];
        cll.extend(self.max_cll.to_be_bytes());
        cll.extend(self.max_fall.to_be_bytes());
        let mut mdcv = vec![2];
        // AV1 chromaticity is 0.16 fixed point, luminance 24.8 and 18.14.
        let fixed = |v: u16| ((u32::from(v) * 65536 + 25_000) / 50_000).min(65535) as u16;
        for [x, y] in self.primaries.into_iter().chain([self.white_point]) {
            mdcv.extend(fixed(x).to_be_bytes());
            mdcv.extend(fixed(y).to_be_bytes());
        }
        let scaled = |v: u32, one: u64| ((u64::from(v) * one + 5000) / 10_000) as u32;
        mdcv.extend(scaled(self.max_luminance, 256).to_be_bytes());
        mdcv.extend(scaled(self.min_luminance, 16384).to_be_bytes());
        let mut out = Vec::new();
        for mut payload in [cll, mdcv] {
            payload.push(0x80);
            // Both payloads are under 128 bytes, so the size is one leb128 byte.
            out.extend([(5 << 3) | 2, payload.len() as u8]);
            out.extend(payload);
        }
        out
    }

    /// The access unit with this metadata before its first HEVC picture or after its AV1
    /// sequence header. None when the unit has neither or cannot be walked safely.
    pub fn insert_into(&self, codec: VideoCodec, unit: &[u8]) -> Option<Vec<u8>> {
        let (at, metadata) = match codec {
            VideoCodec::Hevc => (first_hevc_picture(unit)?, self.hevc_sei()),
            VideoCodec::Av1 => (av1_sequence_header_end(unit)?, self.av1_obus()),
            VideoCodec::H264 => return None,
        };
        let mut out = Vec::with_capacity(unit.len() + metadata.len());
        out.extend_from_slice(&unit[..at]);
        out.extend(metadata);
        out.extend_from_slice(&unit[at..]);
        Some(out)
    }
}

/// Offset of the start code (with its leading zero) of the first VCL NAL.
fn first_hevc_picture(unit: &[u8]) -> Option<usize> {
    (0..unit.len().saturating_sub(3)).find_map(|i| {
        (unit[i..i + 3] == [0, 0, 1] && (unit[i + 3] >> 1) & 63 <= 31)
            .then(|| if i > 0 && unit[i - 1] == 0 { i - 1 } else { i })
    })
}

fn av1_sequence_header_end(unit: &[u8]) -> Option<usize> {
    let mut at = 0;
    while let Some(&header) = unit.get(at) {
        // Forbidden bit set or no size field: not walkable.
        if header & 0x80 != 0 || header & 2 == 0 {
            return None;
        }
        at += 1 + usize::from(header & 4 != 0);
        let mut size = 0usize;
        for i in 0..8 {
            let byte = *unit.get(at)?;
            at += 1;
            size |= usize::from(byte & 127) << (7 * i);
            if byte & 128 == 0 {
                break;
            }
        }
        at = at.checked_add(size).filter(|&end| end <= unit.len())?;
        if (header >> 3) & 15 == 1 {
            return Some(at);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unescape(nal: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for &byte in nal {
            if byte == 3 && out.ends_with(&[0, 0]) {
                continue;
            }
            out.push(byte);
        }
        out
    }

    /// Reads the HEVC SEI back into metadata, written from the H.265 SEI syntax.
    fn parse_hevc_sei(nal: &[u8]) -> HdrMetadata {
        let rbsp = unescape(&nal[4..]);
        assert_eq!(rbsp[..4], [0x4e, 0x01, 137, 24]);
        let u16_at = |i: usize| u16::from_be_bytes([rbsp[i], rbsp[i + 1]]);
        let u32_at = |i: usize| u32::from_be_bytes(rbsp[i..i + 4].try_into().unwrap());
        let point = |i: usize| [u16_at(4 + i * 4), u16_at(6 + i * 4)];
        assert_eq!(rbsp[28..30], [144, 4]);
        assert_eq!(rbsp.last(), Some(&0x80));
        HdrMetadata {
            primaries: [point(2), point(0), point(1)],
            white_point: point(3),
            max_luminance: u32_at(20),
            min_luminance: u32_at(24),
            max_cll: u16_at(30),
            max_fall: u16_at(32),
        }
    }

    #[test]
    fn hevc_sei_round_trips_and_escapes_start_code_patterns() {
        assert_eq!(
            parse_hevc_sei(&HdrMetadata::DEFAULT.hevc_sei()),
            HdrMetadata::DEFAULT
        );
        let zeros = HdrMetadata {
            primaries: [[0, 1]; 3],
            white_point: [0, 0],
            max_luminance: 0,
            min_luminance: 1,
            max_cll: 0,
            max_fall: 0,
        };
        let sei = zeros.hevc_sei();
        assert!(
            !sei[4..]
                .windows(3)
                .any(|w| w[0] == 0 && w[1] == 0 && w[2] <= 2)
        );
        assert_eq!(parse_hevc_sei(&sei), zeros);
    }

    #[test]
    fn wire_field_round_trips() {
        let json = serde_json::to_value(HdrMetadata::DEFAULT).unwrap();
        assert_eq!(json["max_cll"], 1000);
        assert_eq!(
            serde_json::from_value::<HdrMetadata>(json).unwrap(),
            HdrMetadata::DEFAULT
        );
    }

    #[test]
    fn av1_obus_carry_fixed_point_values() {
        let obus = HdrMetadata::DEFAULT.av1_obus();
        // HDR_CLL: header, size 6, type 1, 1000, 400, trailing bits.
        assert_eq!(obus[..8], [0x2a, 6, 1, 0x03, 0xe8, 0x01, 0x90, 0x80]);
        // HDR_MDCV: header, size 26, type 2, red x 0.708 = 46399/65536.
        assert_eq!(obus[8..13], [0x2a, 26, 2, 0xb5, 0x3f]);
        // Peak 1000 cd/m2 in 24.8 and 0.005 cd/m2 in 18.14.
        assert_eq!(obus[27..35], [0, 3, 0xe8, 0, 0, 0, 0, 82]);
        assert_eq!(obus.len(), 36);
    }

    #[test]
    fn metadata_lands_in_the_right_place_of_a_keyframe() {
        let meta = HdrMetadata::DEFAULT;
        // VPS, SPS, then an IDR slice behind a three-byte start code.
        let hevc = [
            0, 0, 0, 1, 0x40, 1, 9, 0, 0, 0, 1, 0x42, 1, 9, 0, 0, 1, 0x26, 1, 7,
        ];
        let out = meta.insert_into(VideoCodec::Hevc, &hevc).unwrap();
        let sei = meta.hevc_sei();
        assert_eq!(out[..14], hevc[..14]);
        assert_eq!(out[14..14 + sei.len()], sei[..]);
        assert_eq!(out[14 + sei.len()..], [0, 0, 1, 0x26, 1, 7]);
        // Temporal delimiter, sequence header, frame.
        let av1 = [0x12, 0, 0x0a, 2, 9, 9, 0x32, 1, 7];
        let out = meta.insert_into(VideoCodec::Av1, &av1).unwrap();
        assert_eq!(out[..6], av1[..6]);
        assert_eq!(out[6..42], meta.av1_obus()[..]);
        assert_eq!(out[42..], av1[6..]);
        // Units with no picture, no sequence header or no size fields stay unchanged.
        assert!(meta.insert_into(VideoCodec::Hevc, &hevc[..14]).is_none());
        assert!(
            meta.insert_into(VideoCodec::Av1, &[0x12, 0, 0x32, 1, 7])
                .is_none()
        );
        assert!(meta.insert_into(VideoCodec::Av1, &[0x08, 0x0a]).is_none());
        assert!(meta.insert_into(VideoCodec::Av1, &[0x0a, 9, 1]).is_none());
        assert!(meta.insert_into(VideoCodec::H264, &hevc).is_none());
    }
}
