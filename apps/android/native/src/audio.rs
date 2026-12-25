//! Attachment-local audio decode after epoch/FEC/ordering checks.
use anyhow::{Result, ensure};
use mss_audio::{AudioCodec, AudioLayout, MAX_CONSECUTIVE_PLC, OpusDecoder};
use mss_transport::{MediaFrame, MediaKind};
pub struct AudioChunk {
    pub data: Vec<u8>,
    pub pts_ns: Option<u64>,
}
pub struct AudioReceiver {
    codec: AudioCodec,
    epoch: u64,
    next: u64,
    decoder: Option<OpusDecoder>,
    delay_ns: u64,
    trim_frames: usize,
    /// Bytes of one S16 frame of the layout.
    frame: usize,
    layout: AudioLayout,
    /// Nanoseconds in one Opus packet: 5 ms, or 10 ms when the reply says so.
    packet_ns: u64,
    /// The source timestamp the packet `next` carries, from the last one decoded.
    next_pts: Option<u64>,
    /// Packets concealed by [`Self::conceal_next`] since the last one decoded.
    on_time: usize,
}
impl AudioReceiver {
    #[cfg(test)]
    pub fn new(codec: AudioCodec, epoch: u64) -> Result<Self> {
        Self::with_delay(codec, epoch, 0, 2)
    }
    /// `channels` is 2, 6 (5.1) or 8 (7.1), as the stream reply negotiated.
    pub fn with_delay(
        codec: AudioCodec,
        epoch: u64,
        delay_samples: u32,
        channels: u8,
    ) -> Result<Self> {
        let layout = AudioLayout::from_channels(channels)
            .ok_or_else(|| anyhow::anyhow!("invalid audio channel count"))?;
        ensure!(
            delay_samples <= 960 && (codec == AudioCodec::Opus || delay_samples == 0),
            "invalid codec delay metadata"
        );
        Ok(Self {
            codec,
            epoch,
            next: 0,
            delay_ns: u64::from(delay_samples) * 1_000_000_000 / 48000,
            trim_frames: delay_samples as usize,
            frame: layout.channels() * 2,
            layout,
            packet_ns: 5_000_000,
            next_pts: None,
            on_time: 0,
            decoder: if codec == AudioCodec::Opus {
                Some(OpusDecoder::for_layout(layout)?)
            } else {
                None
            },
        })
    }
    /// The reply's `audio_frame_ms` (5 or 10): rebuilds the Opus decoder for it.
    pub fn set_frame_ms(&mut self, frame_ms: u8) -> Result<()> {
        if let Some(decoder) = &mut self.decoder {
            *decoder = OpusDecoder::for_stream(self.layout, frame_ms)?;
            self.packet_ns = decoder.frame_ns();
        }
        Ok(())
    }
    /// One packet's duration.
    pub fn packet_duration(&self) -> std::time::Duration {
        std::time::Duration::from_nanos(self.packet_ns)
    }
    /// Whether [`Self::conceal_next`] would conceal a packet now.
    pub fn can_conceal(&self) -> bool {
        self.decoder.is_some()
            && self.next != 0
            && self.next != u64::MAX
            && self.on_time < MAX_CONSECUTIVE_PLC
    }
    /// Conceals the packet `next` before it arrives, so the output does not run dry while it is
    /// late; it is then refused as old. None for a codec without concealment, before the first
    /// packet, or after [`MAX_CONSECUTIVE_PLC`] in a row.
    pub fn conceal_next(&mut self) -> Result<Option<AudioChunk>> {
        if !self.can_conceal() {
            return Ok(None);
        }
        let Some(decoder) = &mut self.decoder else {
            return Ok(None);
        };
        let next = self.next + 1;
        let chunk = AudioChunk {
            data: decoder.conceal()?,
            pts_ns: self.next_pts,
        };
        self.on_time += 1;
        self.next = next;
        self.next_pts = self
            .next_pts
            .and_then(|pts| pts.checked_add(self.packet_ns));
        Ok(self.adjust(vec![chunk]).pop())
    }
    /// A packet whose id was concealed on time but whose audio starts at or past the concealed
    /// end: the host numbers packets without gaps, so after a capture stall new audio reuses them.
    pub fn resumes(&self, frame: &MediaFrame) -> bool {
        self.on_time > 0
            && frame.frame_id < self.next
            && frame
                .pts_ns
                .zip(self.next_pts)
                .is_some_and(|(pts, end)| pts >= end)
    }
    pub fn decode(&mut self, frame: MediaFrame) -> Result<Vec<AudioChunk>> {
        ensure!(
            frame.kind == MediaKind::Audio && frame.epoch == self.epoch,
            "audio attachment mismatch"
        );
        ensure!(frame.frame_id < u64::MAX, "audio sequence exhausted");
        if frame.frame_id < self.next {
            if !self.resumes(&frame) {
                return Ok(vec![]);
            }
            // The host lost capture time, not the packet: play it, with no concealment for the gap.
            self.next = frame.frame_id;
        }
        let mut out = Vec::new();
        self.next_pts = frame.pts_ns.and_then(|pts| pts.checked_add(self.packet_ns));
        self.on_time = 0;
        if let Some(decoder) = &mut self.decoder {
            let missing = frame.frame_id - self.next;
            let first_missing = match frame.pts_ns {
                Some(pts) => Some(
                    pts.checked_sub(
                        missing
                            .checked_mul(self.packet_ns)
                            .ok_or_else(|| anyhow::anyhow!("audio gap overflow"))?,
                    )
                    .ok_or_else(|| anyhow::anyhow!("audio timestamp precedes missing samples"))?,
                ),
                None => None,
            };
            for i in 0..missing.min((MAX_CONSECUTIVE_PLC + 1) as u64) {
                out.push(AudioChunk {
                    data: decoder.conceal()?,
                    pts_ns: first_missing.map(|pts| pts + i * self.packet_ns),
                });
            }
            out.push(AudioChunk {
                data: decoder.decode_pcm(&frame.payload)?,
                pts_ns: frame.pts_ns,
            });
        } else if self.codec.is_bitstream() {
            // One Dolby sync frame, passed to the output as it is; a lost one is not concealed.
            ensure!(
                (8..=4096).contains(&frame.payload.len()) && frame.payload[..2] == [0x0b, 0x77],
                "invalid Dolby frame"
            );
            out.push(AudioChunk {
                data: frame.payload,
                pts_ns: frame.pts_ns,
            });
        } else {
            ensure!(
                self.codec == AudioCodec::RawPcm
                    && !frame.payload.is_empty()
                    && frame.payload.len() <= 65536
                    && frame.payload.len().is_multiple_of(self.frame),
                "invalid PCM frame"
            );
            out.push(AudioChunk {
                data: frame.payload,
                pts_ns: frame.pts_ns,
            });
        }
        self.next = frame.frame_id + 1;
        Ok(self.adjust(out))
    }
    /// Trims the codec priming and moves timestamps back by the codec delay.
    fn adjust(&mut self, out: Vec<AudioChunk>) -> Vec<AudioChunk> {
        let mut adjusted = Vec::with_capacity(out.len());
        for mut chunk in out {
            let trim = self.trim_frames.min(chunk.data.len() / self.frame);
            self.trim_frames -= trim;
            chunk.data.drain(..trim * self.frame);
            if let Some(pts) = chunk.pts_ns {
                let signed = i128::from(pts) - i128::from(self.delay_ns)
                    + (trim as i128) * 1_000_000_000 / 48000;
                chunk.pts_ns = Some(signed.max(0) as u64);
            }
            if !chunk.data.is_empty() {
                adjusted.push(chunk);
            }
        }
        adjusted
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use mss_audio::{FRAME_BYTES, FRAME_SAMPLES, OpusEncoder};
    fn packet(id: u64, epoch: u64, data: Vec<u8>) -> MediaFrame {
        MediaFrame {
            kind: MediaKind::Audio,
            epoch,
            pts_ns: None,
            frame_id: id,
            payload: data,
        }
    }
    #[test]
    fn a_dolby_frame_passes_through_whole_and_anything_else_is_refused() -> Result<()> {
        for codec in [AudioCodec::Ac3, AudioCodec::Eac3] {
            let mut receive = AudioReceiver::with_delay(codec, 42, 0, 6)?;
            let mut frame = vec![0x0b, 0x77];
            frame.resize(1792, 7);
            let mut timed = packet(0, 42, frame.clone());
            timed.pts_ns = Some(64_000_000);
            let out = receive.decode(timed)?;
            assert_eq!(out.len(), 1);
            assert_eq!(
                (out[0].data.as_slice(), out[0].pts_ns),
                (&frame[..], Some(64_000_000))
            );
            // A lost frame is skipped, not concealed; a repeat is dropped.
            assert_eq!(receive.decode(packet(3, 42, frame.clone()))?.len(), 1);
            assert!(receive.decode(packet(3, 42, frame.clone()))?.is_empty());
            assert!(receive.decode(packet(4, 42, vec![0; 1792])).is_err());
            assert!(receive.decode(packet(5, 42, vec![0x0b, 0x77])).is_err());
            // A bitstream has no codec delay to trim.
            assert!(AudioReceiver::with_delay(codec, 42, 120, 6).is_err());
        }
        Ok(())
    }
    #[test]
    fn opus_loss_concealment_is_bounded_then_valid_audio_resumes() -> Result<()> {
        let mut encode = OpusEncoder::new()?;
        let pcm = vec![2000i16; FRAME_SAMPLES];
        let first = encode.encode_samples(&pcm)?;
        let second = encode.encode_samples(&pcm)?;
        let mut receive = AudioReceiver::new(AudioCodec::Opus, 42)?;
        assert_eq!(receive.decode(packet(0, 42, first))?.len(), 1);
        let missing = receive.decode(packet(2, 42, second.clone()))?;
        assert_eq!(missing.len(), 2);
        assert!(missing.iter().all(|frame| frame.data.len() == FRAME_BYTES));
        let long = receive.decode(packet(100000, 42, second))?;
        assert_eq!(long.len(), MAX_CONSECUTIVE_PLC + 2);
        assert!(long[MAX_CONSECUTIVE_PLC].data.iter().all(|v| *v == 0));
        Ok(())
    }
    #[test]
    fn a_packet_concealed_ahead_is_refused_when_it_arrives_and_the_limit_holds() -> Result<()> {
        let mut encode = OpusEncoder::new()?;
        let mut timed = |id: u64| -> Result<MediaFrame> {
            let mut frame = packet(
                id,
                42,
                encode.encode_samples(&vec![2000i16; FRAME_SAMPLES])?,
            );
            frame.pts_ns = Some(70_000_000 + id * 5_000_000);
            Ok(frame)
        };
        let mut receive = AudioReceiver::new(AudioCodec::Opus, 42)?;
        assert!(
            receive.conceal_next()?.is_none(),
            "nothing before the first packet"
        );
        receive.decode(timed(0)?)?;
        let ahead = receive.conceal_next()?.unwrap();
        assert_eq!(
            (ahead.pts_ns, ahead.data.len()),
            (Some(75_000_000), FRAME_BYTES)
        );
        assert!(receive.decode(timed(1)?)?.is_empty());
        assert_eq!(receive.decode(timed(2)?)?.len(), 1);
        let ahead = std::iter::from_fn(|| receive.conceal_next().unwrap()).count();
        assert_eq!(ahead, MAX_CONSECUTIVE_PLC);
        // Raw PCM has no concealment.
        let mut raw = AudioReceiver::new(AudioCodec::RawPcm, 42)?;
        raw.decode(packet(0, 42, vec![1; 16]))?;
        assert!(raw.conceal_next()?.is_none());
        Ok(())
    }
    #[test]
    fn attachment_epoch_reset_cannot_inherit_old_codec_history() -> Result<()> {
        let mut encoder = OpusEncoder::new()?;
        let data = encoder.encode_samples(&vec![3000; FRAME_SAMPLES])?;
        let mut receive = AudioReceiver::new(AudioCodec::Opus, 43)?;
        assert!(receive.decode(packet(0, 42, data.clone())).is_err());
        let new = receive.decode(packet(0, 43, data.clone()))?;
        let fresh = AudioReceiver::new(AudioCodec::Opus, 43)?.decode(packet(0, 43, data))?;
        assert_eq!(new[0].data, fresh[0].data);
        Ok(())
    }
    #[test]
    fn raw_pcm_stays_compatible_and_rejects_incomplete_stereo() -> Result<()> {
        let mut r = AudioReceiver::new(AudioCodec::RawPcm, 42)?;
        assert!(r.decode(packet(0, 42, vec![1; 3])).is_err());
        assert_eq!(r.decode(packet(0, 42, vec![1; 16]))?[0].data, vec![1; 16]);
        assert!(r.decode(packet(0, 42, vec![1; 16]))?.is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod delay_tests {
    use super::*;
    use mss_audio::{FRAME_SAMPLES, OpusEncoder};
    #[test]
    fn codec_priming_trim_preserves_signed_source_pts_before_zero_clamp() -> Result<()> {
        let mut encoder = OpusEncoder::new()?;
        let delay = encoder.lookahead_samples()?;
        assert_eq!(delay, 120);
        let mut decoder = AudioReceiver::with_delay(AudioCodec::Opus, 42, delay, 2)?;
        let make = |id, pts, payload| MediaFrame {
            kind: MediaKind::Audio,
            epoch: 42,
            pts_ns: Some(pts),
            frame_id: id,
            payload,
        };
        let first = decoder.decode(make(
            0,
            50_000_000,
            encoder.encode_samples(&vec![0; FRAME_SAMPLES])?,
        ))?;
        assert_eq!(first[0].data.len(), 480);
        assert_eq!(first[0].pts_ns, Some(50_000_000));
        let next = decoder.decode(make(
            1,
            55_000_000,
            encoder.encode_samples(&vec![0; FRAME_SAMPLES])?,
        ))?;
        assert_eq!(next[0].data.len(), 960);
        assert_eq!(next[0].pts_ns, Some(52_500_000));
        let mut zero = AudioReceiver::with_delay(AudioCodec::Opus, 43, 120, 2)?;
        let chunk = zero.decode(MediaFrame {
            kind: MediaKind::Audio,
            epoch: 43,
            pts_ns: Some(0),
            frame_id: 0,
            payload: encoder.encode_samples(&vec![0; FRAME_SAMPLES])?,
        })?;
        assert_eq!(chunk[0].pts_ns, Some(0));
        Ok(())
    }
    #[test]
    fn surround_decodes_whole_frames_of_its_channel_count() -> Result<()> {
        use mss_audio::{AudioLayout, OpusEncoder};
        for layout in [AudioLayout::Surround51, AudioLayout::Surround71] {
            let channels = layout.channels();
            let mut encoder = OpusEncoder::for_layout(layout)?;
            let mut decoder = AudioReceiver::with_delay(AudioCodec::Opus, 42, 120, channels as u8)?;
            let mut frame = |id| MediaFrame {
                kind: MediaKind::Audio,
                epoch: 42,
                pts_ns: Some(id * 5_000_000),
                frame_id: id,
                payload: encoder
                    .encode_samples(&vec![0; layout.frame_samples()])
                    .unwrap(),
            };
            // The codec delay trims 120 frames of every channel, not 120 stereo frames.
            assert_eq!(decoder.decode(frame(0))?[0].data.len(), 120 * channels * 2);
            // A lost packet is concealed at the layout's size.
            let chunks = decoder.decode(frame(2))?;
            assert_eq!(chunks.len(), 2);
            assert!(chunks.iter().all(|c| c.data.len() == layout.frame_bytes()));
        }
        assert!(AudioReceiver::with_delay(AudioCodec::Opus, 42, 0, 3).is_err());
        Ok(())
    }
    #[test]
    fn ten_ms_packets_decode_and_conceal_in_ten_ms_steps() -> Result<()> {
        let mut encoder = OpusEncoder::for_stream(AudioLayout::Stereo, 10, false)?;
        let data = encoder.encode_samples(&vec![0; encoder.frame_samples()])?;
        let mut receiver = AudioReceiver::new(AudioCodec::Opus, 42)?;
        receiver.set_frame_ms(10)?;
        let packet = |id: u64| MediaFrame {
            kind: MediaKind::Audio,
            epoch: 42,
            frame_id: id,
            pts_ns: Some(1_000_000_000 + id * 10_000_000),
            payload: data.clone(),
        };
        assert_eq!(receiver.decode(packet(0))?.len(), 1);
        let chunks = receiver.decode(packet(2))?;
        assert_eq!(
            chunks
                .iter()
                .map(|c| (c.pts_ns, c.data.len()))
                .collect::<Vec<_>>(),
            [(Some(1_010_000_000), 1920), (Some(1_020_000_000), 1920)]
        );
        // A 5 ms decoder refuses the longer packet.
        assert!(
            AudioReceiver::new(AudioCodec::Opus, 42)?
                .decode(packet(0))
                .is_err()
        );
        Ok(())
    }
}
