//! The DualSense speaker codec, separate from the 5 ms game audio codec.
use anyhow::{Context, Result, ensure};

/// 10 ms stereo restricted-low-delay Opus for the DualSense speaker subpacket.
/// Game audio keeps its independent 5 ms codec and wire format.
pub struct ControllerOpusEncoder {
    inner: opus::Encoder,
}
impl ControllerOpusEncoder {
    pub fn new() -> Result<Self> {
        let mut inner =
            opus::Encoder::new(48_000, opus::Channels::Stereo, opus::Application::LowDelay)?;
        inner.set_bitrate(opus::Bitrate::Bits(160_000))?;
        inner.set_vbr(false)?;
        inner.set_dtx(false)?;
        inner.set_complexity(5)?;
        inner.set_force_channels(Some(opus::Channels::Stereo))?;
        inner.set_expert_frame_duration(opus::FrameSize::Ms10)?;
        inner.set_inband_fec(false)?;
        Ok(Self { inner })
    }
    pub fn encode_samples(&mut self, pcm: &[i16]) -> Result<Vec<u8>> {
        ensure!(
            pcm.len() == 960,
            "controller Opus requires 480 stereo samples"
        );
        let mut packet = vec![0; 200];
        let len = self
            .inner
            .encode(pcm, &mut packet)
            .context("encode controller speaker Opus")?;
        ensure!(
            (1..=200).contains(&len),
            "invalid controller Opus packet size"
        );
        packet.truncate(len);
        Ok(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn controller_opus_is_stereo_ten_ms_cbr_with_a_200_byte_budget() {
        let mut encoder = ControllerOpusEncoder::new().unwrap();
        assert_eq!(
            encoder.inner.get_application().unwrap(),
            opus::Application::LowDelay
        );
        assert_eq!(
            encoder.inner.get_expert_frame_duration().unwrap(),
            opus::FrameSize::Ms10
        );
        let mut decoder = opus::Decoder::new(48_000, opus::Channels::Stereo).unwrap();
        let mut decoded = [0i16; 960];
        for tick in 0..100 {
            let pcm: Vec<_> = (0..960)
                .map(|i| (((tick * 960 + i) as f32 * 0.07).sin() * 24000.) as i16)
                .collect();
            let packet = encoder.encode_samples(&pcm).unwrap();
            assert_eq!(packet.len(), 200, "160 kbit/s CBR over 10 ms");
            assert_eq!(
                opus::packet::get_nb_channels(&packet).unwrap(),
                opus::Channels::Stereo
            );
            assert_eq!(decoder.decode(&packet, &mut decoded, false).unwrap(), 480);
        }
        assert!(encoder.encode_samples(&[0; 480]).is_err());
        assert!(encoder.encode_samples(&[0; 1920]).is_err());
    }
}
