//! This device's microphone to the host (build list 150): 20 ms frames of mono 48 kHz PCM
//! from AudioRecord, sent as Opus voice in `MediaKind::Microphone` datagrams, only to a host
//! that lists `microphone-v1`.
use mss_transport::{MediaKind, quinn};
use std::{collections::VecDeque, sync::Mutex};

/// Frames waiting for the worker; older ones are dropped, never sent late.
const MAX_WAITING: usize = 5;

#[derive(Default)]
pub(crate) struct Mailbox(Mutex<VecDeque<Vec<i16>>>);
impl Mailbox {
    /// One recorded frame. Anything that is not 20 ms is refused.
    pub(crate) fn push(&self, frame: Vec<i16>) -> bool {
        if frame.len() != mss_audio::MIC_FRAME_SAMPLES {
            return false;
        }
        let mut waiting = self.0.lock().unwrap();
        if waiting.len() == MAX_WAITING {
            waiting.pop_front();
        }
        waiting.push_back(frame);
        true
    }
    fn take(&self) -> VecDeque<Vec<i16>> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// The worker's side: the encoder and the packet count of this connection.
#[derive(Default)]
pub(crate) struct Sender {
    encoder: Option<mss_audio::MicrophoneEncoder>,
    sequence: u64,
}
impl Sender {
    /// The datagrams of every waiting frame. With `supported` false (a host that does not
    /// list the capability, or no stream yet) the frames are thrown away and nothing is made.
    pub(crate) fn datagrams(
        &mut self,
        mailbox: &Mailbox,
        supported: bool,
        epoch: u64,
        mtu: usize,
    ) -> anyhow::Result<Vec<mss_transport::bytes::Bytes>> {
        let frames = mailbox.take();
        let mut out = Vec::new();
        if !supported || epoch == 0 {
            return Ok(out);
        }
        for frame in frames {
            if self.encoder.is_none() {
                self.encoder = Some(mss_audio::MicrophoneEncoder::new()?);
            }
            let packet = self.encoder.as_mut().expect("made above").encode(&frame)?;
            out.extend(mss_transport::fragment_epoch(
                MediaKind::Microphone,
                epoch,
                self.sequence,
                &packet,
                mtu.min(1200),
            )?);
            self.sequence += 1;
        }
        Ok(out)
    }
    /// Sends them; a full datagram queue drops voice instead of ending the stream.
    pub(crate) fn send(
        &mut self,
        mailbox: &Mailbox,
        supported: bool,
        epoch: u64,
        connection: &quinn::Connection,
    ) {
        let Some(mtu) = connection.max_datagram_size() else {
            mailbox.take();
            return;
        };
        for part in self
            .datagrams(mailbox, supported, epoch, mtu)
            .unwrap_or_default()
        {
            let _ = connection.send_datagram(part);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_host_gets_no_microphone_datagram_and_a_listing_host_gets_voice_packets() {
        let (mailbox, mut sender) = (Mailbox::default(), Sender::default());
        let frame = || vec![500i16; mss_audio::MIC_FRAME_SAMPLES];
        assert!(!mailbox.push(vec![0; 480]));
        assert!(mailbox.push(frame()));
        assert!(
            sender
                .datagrams(&mailbox, false, 7, 1200)
                .unwrap()
                .is_empty()
        );
        // Thrown away, not kept for later.
        assert!(
            sender
                .datagrams(&mailbox, true, 7, 1200)
                .unwrap()
                .is_empty()
        );
        assert!(mailbox.push(frame()));
        assert!(
            sender
                .datagrams(&mailbox, true, 0, 1200)
                .unwrap()
                .is_empty()
        );
        for _ in 0..8 {
            assert!(mailbox.push(frame()));
        }
        let parts = sender.datagrams(&mailbox, true, 7, 1200).unwrap();
        assert_eq!(parts.len(), MAX_WAITING);
        let mut reassembler = mss_transport::Reassembler::default();
        let mut decoder = mss_audio::MicrophoneDecoder::new().unwrap();
        for (sequence, part) in parts.iter().enumerate() {
            let frame = reassembler
                .push(part, std::time::Instant::now())
                .unwrap()
                .unwrap();
            assert_eq!(
                (frame.kind, frame.epoch, frame.frame_id),
                (MediaKind::Microphone, 7, sequence as u64)
            );
            assert_eq!(decoder.decode(&frame.payload).unwrap().len(), 960);
        }
    }
}
