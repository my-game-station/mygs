//! The video gate after loss: only a picture that restarts decoding passes. H.264 uses the shared
//! IDR gate; HEVC waits for an IRAP picture that carries its VPS, SPS and PPS and AV1 for a shown key
//! frame with its sequence header (the decoder is flushed on loss, and the host's encoder repeats
//! the headers with every key frame). The detectors are shared with the Linux client.
use std::borrow::Cow;

use mss_transport::h264_recovery::VideoRecovery as H264Recovery;
use mss_transport::hevc_recovery::KeyframeGate;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Codec {
    #[default]
    H264,
    Hevc,
    Av1,
}
impl Codec {
    pub(crate) fn parse(name: &str) -> Self {
        match name {
            "hevc" => Self::Hevc,
            "av1" => Self::Av1,
            _ => Self::H264,
        }
    }
}

pub(crate) enum VideoRecovery {
    H264(H264Recovery),
    Keyframe(KeyframeGate),
}
impl Default for VideoRecovery {
    fn default() -> Self {
        Self::new(Codec::H264)
    }
}
impl VideoRecovery {
    pub(crate) fn new(codec: Codec) -> Self {
        match codec {
            Codec::H264 => Self::H264(H264Recovery::default()),
            Codec::Hevc => Self::Keyframe(KeyframeGate::hevc()),
            Codec::Av1 => Self::Keyframe(KeyframeGate::av1()),
        }
    }
    pub(crate) fn ready(&self) -> bool {
        match self {
            Self::H264(gate) => gate.ready(),
            Self::Keyframe(gate) => gate.ready(),
        }
    }
    pub(crate) fn gated(&self) -> u64 {
        match self {
            Self::H264(gate) => gate.gated,
            Self::Keyframe(gate) => gate.gated,
        }
    }
    pub(crate) fn recovered(&self) -> u64 {
        match self {
            Self::H264(gate) => gate.recovered,
            Self::Keyframe(gate) => gate.recovered,
        }
    }
    pub(crate) fn discontinuity(&mut self) {
        match self {
            Self::H264(gate) => gate.discontinuity(),
            Self::Keyframe(gate) => gate.discontinuity(),
        }
    }
    /// The host named the next unit a recovery point (reference invalidation): the gate opens
    /// without a restart picture. Only for a decoder that was not flushed.
    pub(crate) fn resume(&mut self) {
        match self {
            Self::H264(gate) => gate.resume(),
            Self::Keyframe(gate) => gate.resume(),
        }
    }
    /// The unit to decode: borrowed when passed unchanged, owned when H.264 restored parameter sets.
    pub(crate) fn accept<'a>(&mut self, data: &'a [u8]) -> Option<Cow<'a, [u8]>> {
        match self {
            Self::H264(gate) => gate.accept(data),
            Self::Keyframe(gate) => gate.accept(data).then_some(Cow::Borrowed(data)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hevc(types: &[u8]) -> Vec<u8> {
        types
            .iter()
            .flat_map(|t| [0, 0, 0, 1, t << 1, 1, 0xaa])
            .collect()
    }

    #[test]
    fn hevc_waits_for_an_irap_picture_with_its_parameter_sets() {
        let mut gate = VideoRecovery::new(Codec::Hevc);
        assert!(gate.accept(&hevc(&[1])).is_none());
        assert!(gate.accept(&hevc(&[19])).is_none(), "no parameter sets yet");
        assert!(gate.accept(&hevc(&[32, 33, 34, 19])).is_some());
        assert!(gate.accept(&hevc(&[1])).is_some());
        gate.discontinuity();
        assert!(gate.accept(&hevc(&[1])).is_none());
        assert!(
            gate.accept(&hevc(&[20])).is_none(),
            "the sets must come with the IRAP"
        );
        assert!(gate.accept(&hevc(&[32, 33, 34, 20])).is_some());
        assert_eq!((gate.gated(), gate.recovered()), (4, 2));
        let unit = hevc(&[0, 0, 1]);
        assert!(matches!(gate.accept(&unit), Some(Cow::Borrowed(b)) if b == unit.as_slice()));
    }

    #[test]
    fn av1_waits_for_a_shown_key_frame_with_its_sequence_header() {
        let mut gate = VideoRecovery::new(Codec::Av1);
        // temporal delimiter, then a frame OBU: no sequence header.
        let frame = [0x12, 0x00, 0x32, 0x02, 0x30, 0xbb];
        assert!(gate.accept(&frame).is_none());
        let key = [0x12, 0x00, 0x0a, 0x01, 0x00, 0x32, 0x01, 0x10];
        let inter = [0x12, 0x00, 0x0a, 0x01, 0x00, 0x32, 0x01, 0x30];
        assert!(
            gate.accept(&inter).is_none(),
            "a sequence header alone is no restart"
        );
        assert!(gate.accept(&key).is_some());
        assert!(gate.accept(&frame).is_some());
        assert_eq!((gate.gated(), gate.recovered()), (2, 1));
    }
}
