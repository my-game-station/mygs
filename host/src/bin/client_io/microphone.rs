//! Client side of microphone passthrough (`streaming.microphone`, build list 150): this
//! device's microphone as Opus voice packets in `MediaKind::Microphone` datagrams.
use anyhow::{Context, Result};
use mss_audio::MicrophoneEncoder;
use mss_transport::{MediaKind, bytes::Bytes, fragment_epoch};

/// Whether to record at all: the setting is on and the host lists the capability. A host
/// that does not (an older one, or one whose owner keeps it off) is never sent the kind.
pub(crate) fn wanted(setting: bool, server_capabilities: &[String]) -> bool {
    setting && mss_transport::microphone_supported(server_capabilities)
}

/// The datagrams of one voice packet.
fn datagrams(epoch: u64, sequence: u64, packet: &[u8], mtu: usize) -> Result<Vec<Bytes>> {
    fragment_epoch(
        MediaKind::Microphone,
        epoch,
        sequence,
        packet,
        mtu.min(1200),
    )
}

pub(crate) struct Sender {
    capture: mss_player::Microphone,
    encoder: MicrophoneEncoder,
    sequence: u64,
}
impl Sender {
    /// On the thread that started SDL.
    pub(crate) fn open() -> Result<Self> {
        Ok(Self {
            capture: mss_player::Microphone::open()?,
            encoder: MicrophoneEncoder::new()?,
            sequence: 0,
        })
    }
    /// Sends every whole frame recorded since the last call. A full send queue drops the
    /// packet; any other error ends the microphone.
    pub(crate) fn pump(
        &mut self,
        connection: &mss_transport::quinn::Connection,
        epoch: u64,
    ) -> Result<()> {
        let mut frame = [0i16; mss_player::MICROPHONE_FRAME_SAMPLES];
        while self.capture.read(&mut frame)? {
            let packet = self.encoder.encode(&frame)?;
            let mtu = connection
                .max_datagram_size()
                .context("host does not accept datagrams")?;
            for part in datagrams(epoch, self.sequence, &packet, mtu)? {
                connection.send_datagram(part)?;
            }
            self.sequence += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_recorded_for_an_old_host_or_while_the_setting_is_off() {
        let listing = vec![
            "audio-layout-v1".to_string(),
            mss_transport::MICROPHONE_CAPABILITY.to_string(),
        ];
        let old = vec!["audio-layout-v1".to_string(), "clipboard-v1".to_string()];
        assert!(wanted(true, &listing));
        assert!(!wanted(false, &listing));
        assert!(!wanted(true, &old));
        assert!(!wanted(true, &[]));
    }

    #[test]
    fn a_voice_packet_crosses_the_wire_as_one_microphone_frame() {
        let mut encoder = MicrophoneEncoder::new().unwrap();
        let mut decoder = mss_audio::MicrophoneDecoder::new().unwrap();
        let mut reassembler = mss_transport::Reassembler::default();
        for sequence in 0..3 {
            let packet = encoder
                .encode(&[1_000; mss_audio::MIC_FRAME_SAMPLES])
                .unwrap();
            let parts = datagrams(42, sequence, &packet, 1350).unwrap();
            assert_eq!(parts.len(), 1);
            let frame = reassembler
                .push(&parts[0], std::time::Instant::now())
                .unwrap()
                .unwrap();
            assert_eq!(
                (frame.kind, frame.epoch, frame.frame_id),
                (MediaKind::Microphone, 42, sequence)
            );
            assert_eq!(frame.payload, packet);
            assert_eq!(
                decoder.decode(&frame.payload).unwrap().len(),
                mss_audio::MIC_FRAME_SAMPLES
            );
        }
        // The kind byte an older host does not know: its parser refuses the datagram.
        assert_eq!(MediaKind::Microphone as u8, 9);
    }
}
