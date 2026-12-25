//! Negotiated-duration (5 or 10 ms) low-delay Opus codec boundary for independently implemented MyGS.
//! One codec instance belongs to one attachment. Network ordering, timestamps,
//! scheduling and attachment epochs remain the transport coordinator's job.
mod controller;
mod microphone;
use anyhow::{Context, Result, ensure};
pub use controller::ControllerOpusEncoder;
pub use microphone::{MIC_FRAME_SAMPLES, MicrophoneDecoder, MicrophoneEncoder};
use serde::{Deserialize, Serialize};
pub const SAMPLE_RATE: u32 = 48_000;
pub const SAMPLES_PER_CHANNEL: usize = 240;
/// Opus frame durations a stream may negotiate (`audio-frame-v1`); 5 ms without it.
pub const FRAME_MS: [u8; 2] = [5, 10];
/// Samples per channel in one Opus frame of `frame_ms` (5 or 10) milliseconds.
pub const fn samples_per_channel(frame_ms: u8) -> usize {
    SAMPLE_RATE as usize / 1000 * frame_ms as usize
}
/// Video bitrate from which a surround stream gets [`AudioLayout::high_quality_bitrate`].
pub const HIGH_QUALITY_VIDEO_KBPS: u32 = 50_000;
/// One stereo 5 ms frame; other layouts use [`AudioLayout::frame_samples`].
pub const FRAME_SAMPLES: usize = AudioLayout::Stereo.frame_samples();
pub const FRAME_BYTES: usize = AudioLayout::Stereo.frame_bytes();
pub const MAX_OPUS_PACKET: usize = 1000;
pub const DEFAULT_BITRATE: i32 = 128_000;
const MAX_PLC_MS: u8 = 50;
/// Maximum packet count for 5 ms frames. The decoder limits concealment to 50 ms.
pub const MAX_CONSECUTIVE_PLC: usize = MAX_PLC_MS as usize / 5;
/// Channel layout of one attachment's audio. PCM is interleaved S16LE in WAVE order:
/// FL FR, then FC LFE BL BR for 5.1, then SL SR for 7.1. The wire carries the channel count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioLayout {
    #[default]
    Stereo,
    Surround51,
    Surround71,
}
impl AudioLayout {
    pub const fn from_channels(channels: u8) -> Option<Self> {
        match channels {
            2 => Some(Self::Stereo),
            6 => Some(Self::Surround51),
            8 => Some(Self::Surround71),
            _ => None,
        }
    }
    pub const fn channels(self) -> usize {
        match self {
            Self::Stereo => 2,
            Self::Surround51 => 6,
            Self::Surround71 => 8,
        }
    }
    /// Samples in one 5 ms frame, all channels.
    pub const fn frame_samples(self) -> usize {
        SAMPLES_PER_CHANNEL * self.channels()
    }
    /// S16LE bytes in one 5 ms frame.
    pub const fn frame_bytes(self) -> usize {
        self.frame_samples() * 2
    }
    /// Constant Opus bitrate; one packet is `bitrate / 1600` bytes (80, 160, 281).
    pub const fn bitrate(self) -> i32 {
        match self {
            Self::Stereo => DEFAULT_BITRATE,
            Self::Surround51 => 256_000,
            Self::Surround71 => 450_000,
        }
    }
    /// The high-quality row for a fast receiver on a high video bitrate: transparent
    /// surround. Stereo is unchanged.
    pub const fn high_quality_bitrate(self) -> i32 {
        match self {
            Self::Stereo => DEFAULT_BITRATE,
            Self::Surround51 => 512_000,
            Self::Surround71 => 640_000,
        }
    }
    /// Opus multistream shape: streams, coupled streams, and the stream channel each
    /// WAVE-order input channel feeds. Front, back and side pairs are coupled; FC and LFE mono.
    fn streams(self) -> (u8, u8, &'static [u8]) {
        match self {
            Self::Stereo => (1, 1, &[0, 1]),
            Self::Surround51 => (4, 2, &[0, 1, 4, 5, 2, 3]),
            Self::Surround71 => (5, 3, &[0, 1, 6, 7, 2, 3, 4, 5]),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioCodec {
    #[default]
    RawPcm,
    Opus,
    /// Dolby Digital 5.1, encoded on the host and passed through by the receiver's output.
    /// Only for a receiver that lists it in `audio_passthrough`; 32 ms frames.
    Ac3,
    /// Dolby Digital Plus 5.1, as [`AudioCodec::Ac3`].
    Eac3,
}
impl AudioCodec {
    /// A Dolby bitstream the receiver does not decode.
    pub const fn is_bitstream(self) -> bool {
        matches!(self, Self::Ac3 | Self::Eac3)
    }
    /// The wire name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::RawPcm => "raw_pcm",
            Self::Opus => "opus",
            Self::Ac3 => "ac3",
            Self::Eac3 => "eac3",
        }
    }
    /// Constant bitrate of a 5.1 bitstream: 448 kbps AC3 (1792-byte frames), 256 kbps E-AC3.
    pub const fn bitstream_bitrate(self) -> Option<u32> {
        match self {
            Self::Ac3 => Some(448_000),
            Self::Eac3 => Some(256_000),
            _ => None,
        }
    }
}

enum Encoder {
    Stereo(opus::Encoder),
    Multi(opus::MSEncoder),
}
// The single-stream and multistream encoders share method names, not a trait.
macro_rules! each {
    ($self:expr, $inner:ident => $body:expr) => {
        match $self {
            Encoder::Stereo($inner) => $body,
            Encoder::Multi($inner) => $body,
        }
    };
}
pub struct OpusEncoder {
    inner: Encoder,
    layout: AudioLayout,
    samples: usize,
    pcm_frame: Box<[i16]>,
}
impl OpusEncoder {
    pub fn new() -> Result<Self> {
        Self::with_bitrate(DEFAULT_BITRATE)
    }
    pub fn with_bitrate(bitrate: i32) -> Result<Self> {
        ensure!(
            (64_000..=256_000).contains(&bitrate),
            "Opus stereo bitrate must be 64000..256000 bps"
        );
        Self::build(AudioLayout::Stereo, bitrate, 5)
    }
    /// The layout's encoder at its fixed bitrate. Stereo is the same single stream as `new`.
    pub fn for_layout(layout: AudioLayout) -> Result<Self> {
        Self::build(layout, layout.bitrate(), 5)
    }
    /// The layout's encoder for `frame_ms` (5 or 10) frames, at its high-quality bitrate
    /// when `high_quality`.
    pub fn for_stream(layout: AudioLayout, frame_ms: u8, high_quality: bool) -> Result<Self> {
        let bitrate = if high_quality {
            layout.high_quality_bitrate()
        } else {
            layout.bitrate()
        };
        Self::build(layout, bitrate, frame_ms)
    }
    fn build(layout: AudioLayout, bitrate: i32, frame_ms: u8) -> Result<Self> {
        let duration = match frame_ms {
            5 => opus::FrameSize::Ms5,
            10 => opus::FrameSize::Ms10,
            _ => anyhow::bail!("Opus frames must be 5 or 10 ms"),
        };
        let mut inner = if layout == AudioLayout::Stereo {
            let mut inner = opus::Encoder::new(
                SAMPLE_RATE,
                opus::Channels::Stereo,
                opus::Application::LowDelay,
            )?;
            inner.set_force_channels(Some(opus::Channels::Stereo))?;
            Encoder::Stereo(inner)
        } else {
            let (streams, coupled, mapping) = layout.streams();
            Encoder::Multi(opus::MSEncoder::new(
                SAMPLE_RATE,
                streams,
                coupled,
                mapping,
                opus::Application::LowDelay,
            )?)
        };
        each!(&mut inner, inner => {
            inner.set_bitrate(opus::Bitrate::Bits(bitrate))?;
            inner.set_vbr(false)?;
            inner.set_dtx(false)?;
            inner.set_complexity(5)?;
            inner.set_expert_frame_duration(duration)?;
            inner.set_inband_fec(false)?;
        });
        let samples = samples_per_channel(frame_ms);
        Ok(Self {
            inner,
            layout,
            samples,
            pcm_frame: vec![0; samples * layout.channels()].into_boxed_slice(),
        })
    }
    pub fn layout(&self) -> AudioLayout {
        self.layout
    }
    /// Samples in one frame, all channels.
    pub fn frame_samples(&self) -> usize {
        self.samples * self.layout.channels()
    }
    /// S16LE bytes in one frame.
    pub fn frame_bytes(&self) -> usize {
        self.frame_samples() * 2
    }
    pub fn encode_samples(&mut self, pcm: &[i16]) -> Result<Vec<u8>> {
        ensure!(
            pcm.len() == self.frame_samples(),
            "Opus requires exactly one frame of samples"
        );
        Self::encode_frame(&mut self.inner, pcm)
    }
    fn encode_frame(inner: &mut Encoder, pcm: &[i16]) -> Result<Vec<u8>> {
        let mut packet = vec![0u8; MAX_OPUS_PACKET];
        let length =
            each!(inner, inner => inner.encode(pcm, &mut packet)).context("encode Opus")?;
        ensure!(
            length > 0 && length <= MAX_OPUS_PACKET,
            "invalid encoded Opus size"
        );
        packet.truncate(length);
        Ok(packet)
    }
    pub fn encode_pcm(&mut self, pcm: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            pcm.len() == self.frame_bytes(),
            "Opus requires exactly one S16LE PCM frame"
        );
        for (sample, bytes) in self.pcm_frame.iter_mut().zip(pcm.as_chunks::<2>().0) {
            *sample = i16::from_le_bytes(*bytes);
        }
        Self::encode_frame(&mut self.inner, &self.pcm_frame)
    }
    pub fn encode_float(&mut self, pcm: &[f32]) -> Result<Vec<u8>> {
        ensure!(
            pcm.len() == self.frame_samples()
                && pcm
                    .iter()
                    .all(|v| v.is_finite() && (-1.0..=1.0).contains(v)),
            "Opus float samples must be finite, normalized, and exactly one frame"
        );
        let mut packet = vec![0u8; MAX_OPUS_PACKET];
        let length = each!(&mut self.inner, inner => inner.encode_float(pcm, &mut packet))?;
        ensure!(
            length > 0 && length <= MAX_OPUS_PACKET,
            "invalid encoded Opus size"
        );
        packet.truncate(length);
        Ok(packet)
    }
    pub fn lookahead_samples(&mut self) -> Result<u32> {
        let n = each!(&mut self.inner, inner => inner.get_lookahead())?;
        ensure!(n >= 0, "invalid encoder lookahead");
        Ok(n as u32)
    }
    pub fn reset(&mut self) -> Result<()> {
        each!(&mut self.inner, inner => inner.reset_state())?;
        Ok(())
    }
}
enum Decoder {
    Stereo(opus::Decoder),
    Multi(opus::MSDecoder),
}
impl Decoder {
    fn decode(&mut self, packet: &[u8], samples: &mut [i16]) -> opus::Result<usize> {
        match self {
            Self::Stereo(inner) => inner.decode(packet, samples, false),
            Self::Multi(inner) => inner.decode(packet, samples, false),
        }
    }
    fn reset(&mut self) -> opus::Result<()> {
        match self {
            Self::Stereo(inner) => inner.reset_state(),
            Self::Multi(inner) => inner.reset_state(),
        }
    }
}
pub struct OpusDecoder {
    inner: Decoder,
    layout: AudioLayout,
    samples: usize,
    concealed: usize,
    pcm_frame: Box<[i16]>,
}
impl OpusDecoder {
    pub fn new() -> Result<Self> {
        Self::for_layout(AudioLayout::Stereo)
    }
    pub fn for_layout(layout: AudioLayout) -> Result<Self> {
        Self::for_stream(layout, 5)
    }
    /// The layout's decoder for the negotiated `frame_ms` (5 or 10).
    pub fn for_stream(layout: AudioLayout, frame_ms: u8) -> Result<Self> {
        ensure!(
            FRAME_MS.contains(&frame_ms),
            "Opus frames must be 5 or 10 ms"
        );
        let inner = if layout == AudioLayout::Stereo {
            Decoder::Stereo(opus::Decoder::new(SAMPLE_RATE, opus::Channels::Stereo)?)
        } else {
            let (streams, coupled, mapping) = layout.streams();
            Decoder::Multi(opus::MSDecoder::new(
                SAMPLE_RATE,
                streams,
                coupled,
                mapping,
            )?)
        };
        let samples = samples_per_channel(frame_ms);
        Ok(Self {
            inner,
            layout,
            samples,
            concealed: 0,
            pcm_frame: vec![0; samples * layout.channels()].into_boxed_slice(),
        })
    }
    pub fn layout(&self) -> AudioLayout {
        self.layout
    }
    /// S16LE bytes in one frame.
    pub fn frame_bytes(&self) -> usize {
        self.samples * self.layout.channels() * 2
    }
    /// Nanoseconds in one frame.
    pub fn frame_ns(&self) -> u64 {
        self.samples as u64 * 1_000_000_000 / u64::from(SAMPLE_RATE)
    }
    pub fn decode_samples(&mut self, packet: &[u8]) -> Result<Vec<i16>> {
        let mut pcm = vec![0; self.samples * self.layout.channels()];
        Self::decode_frame(&mut self.inner, packet, self.samples, &mut pcm)?;
        self.concealed = 0;
        Ok(pcm)
    }
    pub fn decode_pcm(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        Self::decode_frame(&mut self.inner, packet, self.samples, &mut self.pcm_frame)?;
        self.concealed = 0;
        Ok(pcm_bytes(&self.pcm_frame))
    }
    fn decode_frame(
        inner: &mut Decoder,
        packet: &[u8],
        samples: usize,
        pcm: &mut [i16],
    ) -> Result<()> {
        ensure!(
            !packet.is_empty() && packet.len() <= MAX_OPUS_PACKET,
            "invalid Opus packet size"
        );
        // A multistream packet starts with its first stream's TOC, so this holds for both.
        ensure!(
            opus::packet::get_nb_samples(packet, SAMPLE_RATE)? == samples,
            "Opus packet duration is not the negotiated one"
        );
        let n = inner.decode(packet, pcm).context("decode Opus")?;
        ensure!(n == samples, "decoded Opus duration changed");
        Ok(())
    }
    /// Conceal exactly one missing packet. Callers must cap sequence gaps before
    /// looping; this method never constructs output proportional to a remote gap.
    pub fn conceal(&mut self) -> Result<Vec<u8>> {
        self.concealed = self.concealed.saturating_add(1);
        let limit = samples_per_channel(MAX_PLC_MS) / self.samples;
        if self.concealed > limit {
            if self.concealed == limit + 1 {
                self.inner.reset()?;
            }
            return Ok(vec![0u8; self.frame_bytes()]);
        }
        let n = self
            .inner
            .decode(&[], &mut self.pcm_frame)
            .context("conceal Opus")?;
        ensure!(n == self.samples, "concealed Opus duration changed");
        Ok(pcm_bytes(&self.pcm_frame))
    }
    pub fn reset(&mut self) -> Result<()> {
        self.inner.reset()?;
        self.concealed = 0;
        Ok(())
    }
}
fn pcm_bytes(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|n| n.to_le_bytes()).collect()
}
