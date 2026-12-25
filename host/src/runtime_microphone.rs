//! The playing device's microphone in the game's private audio session (build list 150,
//! `hosting.device_microphone`). Packets arrive as `MediaKind::Microphone` datagrams of the screen
//! connection; the source and its feed are made at the first one, on a thread of their own
//! (the datagram path holds the host lock and must not wait for `pactl`), and die with
//! the game.
use anyhow::{Result, bail, ensure};
use mss_audio::MicrophoneDecoder;
use mss_media::MicrophoneSource;
use mss_transport::{MediaFrame, MediaKind};
use tokio::sync::oneshot;

/// Listed in the Status reply by a host whose owner turned `hosting.device_microphone` on.
pub const CAPABILITY: &str = mss_transport::MICROPHONE_CAPABILITY;

#[derive(Default)]
pub struct Microphone {
    decoder: Option<MicrophoneDecoder>,
    source: Option<MicrophoneSource>,
    /// The source being made; packets are dropped until it is ready.
    opening: Option<oneshot::Receiver<Result<MicrophoneSource>>>,
    /// Epoch and id of the newest packet played.
    last: Option<(u64, u64)>,
    /// The source could not be made or its feed died: no retry in this session.
    failed: bool,
}
impl Microphone {
    /// The samples of a packet of this session that is newer than the last one.
    fn admit(&mut self, frame: &MediaFrame, epoch: u64) -> Result<Option<Vec<i16>>> {
        ensure!(
            frame.kind == MediaKind::Microphone && frame.epoch == epoch && epoch != 0,
            "wrong microphone epoch/kind"
        );
        if self
            .last
            .is_some_and(|(last_epoch, id)| last_epoch == epoch && frame.frame_id <= id)
        {
            return Ok(None); // late or repeated
        }
        if self.decoder.is_none() || self.last.is_none_or(|(last_epoch, _)| last_epoch != epoch) {
            self.decoder = Some(MicrophoneDecoder::new()?);
        }
        let pcm = self
            .decoder
            .as_mut()
            .expect("made above")
            .decode(&frame.payload)?;
        self.last = Some((epoch, frame.frame_id));
        Ok(Some(pcm))
    }
    /// Plays one packet into the session's microphone. The first one starts the work of
    /// `opener` on its own thread; this never waits for it.
    pub fn accept<O>(
        &mut self,
        frame: &MediaFrame,
        epoch: u64,
        opener: impl FnOnce() -> O,
    ) -> Result<()>
    where
        O: FnOnce() -> Result<MicrophoneSource> + Send + 'static,
    {
        if self.failed {
            return Ok(());
        }
        let Some(pcm) = self.admit(frame, epoch)? else {
            return Ok(());
        };
        if self.source.is_none() {
            let Some(opening) = &mut self.opening else {
                let (ready, opening) = oneshot::channel();
                let open = opener();
                // Dropped unread when the game ended meanwhile: the feed dies with it.
                std::thread::spawn(move || drop(ready.send(open())));
                self.opening = Some(opening);
                return Ok(());
            };
            match opening.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => return Ok(()),
                Ok(Ok(source)) => {
                    self.source = Some(source);
                    mygs_library::log::line("host", "microphone: source added to the game session");
                }
                Ok(Err(error)) => {
                    self.failed = true;
                    return Err(error.context("microphone source"));
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.failed = true;
                    bail!("microphone source: its thread ended");
                }
            }
            self.opening = None;
        }
        if let Err(error) = self.source.as_mut().expect("made above").push(&pcm) {
            (self.source, self.failed) = (None, true);
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(epoch: u64, frame_id: u64, encoder: &mut mss_audio::MicrophoneEncoder) -> MediaFrame {
        MediaFrame {
            kind: MediaKind::Microphone,
            epoch,
            pts_ns: None,
            frame_id,
            payload: encoder.encode(&[0; mss_audio::MIC_FRAME_SAMPLES]).unwrap(),
        }
    }

    #[test]
    fn only_new_packets_of_this_session_are_played() {
        let mut encoder = mss_audio::MicrophoneEncoder::new().unwrap();
        let mut microphone = Microphone::default();
        let first = frame(7, 3, &mut encoder);
        assert_eq!(microphone.admit(&first, 7).unwrap().unwrap().len(), 960);
        assert!(microphone.admit(&first, 7).unwrap().is_none());
        assert!(
            microphone
                .admit(&frame(7, 2, &mut encoder), 7)
                .unwrap()
                .is_none()
        );
        assert!(
            microphone
                .admit(&frame(7, 9, &mut encoder), 7)
                .unwrap()
                .is_some()
        );
        // Another session's packet, epoch zero and another kind are refused.
        assert!(microphone.admit(&frame(6, 10, &mut encoder), 7).is_err());
        assert!(microphone.admit(&frame(0, 10, &mut encoder), 0).is_err());
        let mut other = frame(7, 10, &mut encoder);
        other.kind = MediaKind::Input;
        assert!(microphone.admit(&other, 7).is_err());
        // A resumed session counts from zero again.
        assert!(
            microphone
                .admit(&frame(8, 0, &mut encoder), 8)
                .unwrap()
                .is_some()
        );
        // Not a voice packet.
        let mut junk = frame(8, 1, &mut encoder);
        junk.payload = vec![0xff; 1500];
        assert!(microphone.admit(&junk, 8).is_err());
    }

    #[test]
    fn a_source_that_cannot_be_made_is_not_retried() {
        let mut encoder = mss_audio::MicrophoneEncoder::new().unwrap();
        let mut microphone = Microphone::default();
        let mut opened = 0;
        let (mut errors, mut after) = (0, 0);
        // Until the failure arrives from the opening thread, and three packets past it.
        for id in 0..5000 {
            let result = microphone.accept(&frame(7, id, &mut encoder), 7, || {
                opened += 1;
                || anyhow::bail!("no audio session")
            });
            errors += usize::from(result.is_err());
            after += usize::from(microphone.failed);
            if after > 3 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // Reported once, and the packets after it are dropped quietly.
        assert_eq!((opened, errors), (1, 1));
    }

    #[test]
    fn the_first_packet_does_not_wait_for_the_source() {
        let mut encoder = mss_audio::MicrophoneEncoder::new().unwrap();
        let mut microphone = Microphone::default();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (started, running) = std::sync::mpsc::channel::<()>();
        let mut opener = Some(move || {
            started.send(()).unwrap();
            // As slow as `pactl` on a loaded host: held until the test lets go.
            held.recv().unwrap();
            anyhow::bail!("no audio session")
        });
        // Packets return at once and are dropped while the source is being made.
        for id in 0..3 {
            microphone
                .accept(&frame(7, id, &mut encoder), 7, || opener.take().unwrap())
                .unwrap();
        }
        running.recv().unwrap();
        assert!(microphone.opening.is_some() && !microphone.failed);
        release.send(()).unwrap();
    }
}
