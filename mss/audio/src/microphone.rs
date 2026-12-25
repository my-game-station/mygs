//! Voice codec of the client microphone (client to host): mono 48 kHz Opus, one 20 ms
//! packet per datagram. Ordering and the session epoch stay with the transport.
use anyhow::{Context, Result, ensure};

/// 20 ms of mono 48 kHz.
pub const MIC_FRAME_SAMPLES: usize = 960;
const BITRATE: i32 = 32_000;

pub struct MicrophoneEncoder(opus::Encoder);
impl MicrophoneEncoder {
    pub fn new() -> Result<Self> {
        let mut inner = opus::Encoder::new(
            crate::SAMPLE_RATE,
            opus::Channels::Mono,
            opus::Application::Voip,
        )?;
        inner.set_bitrate(opus::Bitrate::Bits(BITRATE))?;
        inner.set_expert_frame_duration(opus::FrameSize::Ms20)?;
        Ok(Self(inner))
    }
    /// One packet from exactly [`MIC_FRAME_SAMPLES`] samples.
    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>> {
        ensure!(pcm.len() == MIC_FRAME_SAMPLES, "microphone frame is 20 ms");
        let mut packet = vec![0u8; crate::MAX_OPUS_PACKET];
        let length = self.0.encode(pcm, &mut packet).context("encode voice")?;
        ensure!(length > 0, "empty voice packet");
        packet.truncate(length);
        Ok(packet)
    }
}

pub struct MicrophoneDecoder(opus::Decoder);
impl MicrophoneDecoder {
    pub fn new() -> Result<Self> {
        Ok(Self(opus::Decoder::new(
            crate::SAMPLE_RATE,
            opus::Channels::Mono,
        )?))
    }
    /// The packet's 20 ms of samples. A packet of any other length or size is refused: it
    /// comes from another device.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<i16>> {
        ensure!(
            !packet.is_empty() && packet.len() <= crate::MAX_OPUS_PACKET,
            "invalid voice packet size"
        );
        let mut pcm = vec![0i16; MIC_FRAME_SAMPLES];
        let samples = self
            .0
            .decode(packet, &mut pcm, false)
            .context("decode voice")?;
        ensure!(samples == MIC_FRAME_SAMPLES, "voice packet is not 20 ms");
        Ok(pcm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_survives_the_voice_codec_and_other_packets_are_refused() {
        let (mut encoder, mut decoder) = (
            MicrophoneEncoder::new().unwrap(),
            MicrophoneDecoder::new().unwrap(),
        );
        let mut energy = 0u64;
        for frame in 0..10 {
            let pcm: Vec<i16> = (0..MIC_FRAME_SAMPLES)
                .map(|i| {
                    let t = (frame * MIC_FRAME_SAMPLES + i) as f32 / 48_000.0;
                    ((t * 440.0 * std::f32::consts::TAU).sin() * 12_000.0) as i16
                })
                .collect();
            let packet = encoder.encode(&pcm).unwrap();
            assert!(packet.len() < 400);
            let decoded = decoder.decode(&packet).unwrap();
            assert_eq!(decoded.len(), MIC_FRAME_SAMPLES);
            if frame > 2 {
                energy += decoded
                    .iter()
                    .map(|s| u64::from(s.unsigned_abs()))
                    .sum::<u64>();
            }
        }
        // A 12000-peak sine averages about 7600 per sample.
        assert!(energy / (7 * MIC_FRAME_SAMPLES as u64) > 3_000);
        assert!(encoder.encode(&[0; 480]).is_err());
        assert!(decoder.decode(&[]).is_err());
        // A 5 ms stereo game-audio packet is not a voice packet.
        let game = crate::OpusEncoder::new()
            .unwrap()
            .encode_samples(&[0; crate::FRAME_SAMPLES])
            .unwrap();
        assert!(decoder.decode(&game).is_err());
    }
}
