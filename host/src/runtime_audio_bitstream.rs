//! The Dolby encoder of one attachment: an owned ffmpeg fed 5.1 PCM, its output cut into
//! sync frames. Both pipes have their own thread and a bounded queue, so a stalled
//! encoder drops sound instead of stalling the video lane.
use anyhow::{Context, Result, bail};
use mss_media::BitstreamFramer;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel};

pub(super) struct BitstreamEncoder {
    child: Child,
    pcm: SyncSender<Vec<u8>>,
    encoded: Receiver<Vec<u8>>,
    framer: BitstreamFramer,
}
impl BitstreamEncoder {
    pub(super) fn spawn(codec: mss_audio::AudioCodec) -> Result<Self> {
        let bitrate = codec
            .bitstream_bitrate()
            .context("not a Dolby bitstream codec")?;
        let plan = mss_media::audio_bitstream_plan(codec.name(), bitrate)?;
        Self::start(Command::new(&plan.program).args(&plan.args))
    }
    fn start(command: &mut Command) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("start the Dolby encoder (ffmpeg)")?;
        let (mut stdin, mut stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        // 80 ms of PCM and 64 reads of output at most wait in memory.
        let (pcm, queued) = sync_channel::<Vec<u8>>(16);
        let (bytes, encoded) = sync_channel::<Vec<u8>>(64);
        std::thread::spawn(move || {
            // Ends when the encoder is dropped: stdin closes and ffmpeg exits.
            for unit in queued {
                if stdin.write_all(&unit).is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            while let Ok(n @ 1..) = stdout.read(&mut buffer) {
                if bytes.send(buffer[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            pcm,
            encoded,
            framer: BitstreamFramer::default(),
        })
    }
    /// Hand one 5 ms unit of 5.1 S16LE PCM to the encoder; returns the sync frames ready
    /// by now with their capture times (none on most calls, one every 32 ms).
    pub(super) fn encode(&mut self, pts_ns: u64, pcm: Vec<u8>) -> Result<Vec<(u64, Vec<u8>)>> {
        let samples = (pcm.len() / 12) as u64;
        match self.pcm.try_send(pcm) {
            Ok(()) => self.framer.input(pts_ns, samples),
            // The encoder is behind: this unit is lost, the stream keeps its timing.
            Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Disconnected(_)) => bail!("the Dolby encoder stopped"),
        }
        let mut frames = Vec::new();
        loop {
            match self.encoded.try_recv() {
                Ok(bytes) => frames.extend(self.framer.output(&bytes)?),
                Err(TryRecvError::Empty) => return Ok(frames),
                Err(TryRecvError::Disconnected) => bail!("the Dolby encoder stopped"),
            }
        }
    }
}
/// The Dolby frames of one captured unit. A missing or dead encoder costs the sound of
/// this attachment, never its video: it is logged once and the units are dropped.
pub(super) fn frames(
    encoder: &mut Option<BitstreamEncoder>,
    pts_ns: u64,
    pcm: Vec<u8>,
) -> Vec<(u64, Vec<u8>)> {
    match encoder.as_mut().map(|encoder| encoder.encode(pts_ns, pcm)) {
        Some(Ok(frames)) => frames,
        Some(Err(error)) => {
            lost(&error);
            *encoder = None;
            Vec::new()
        }
        None => Vec::new(),
    }
}
pub(super) fn lost(error: &anyhow::Error) {
    mygs_library::log::line(
        "host",
        &format!("Dolby audio lost, video continues: {error:#}"),
    );
}
impl Drop for BitstreamEncoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_encoder_that_exits_only_loses_the_sound() {
        // Stands for an ffmpeg that crashed or lacks the encoder: it exits at once.
        let mut encoder = Some(BitstreamEncoder::start(&mut Command::new("true")).unwrap());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while encoder.is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "the exit went unnoticed"
            );
            assert!(frames(&mut encoder, 0, vec![0; 240 * 12]).is_empty());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // Later units are dropped without an encoder.
        assert!(frames(&mut encoder, 0, vec![0; 240 * 12]).is_empty());
    }
    #[test]
    #[ignore = "needs ffmpeg with the ac3 and eac3 encoders"]
    fn ffmpeg_turns_pcm_into_whole_sync_frames_every_32_ms() {
        for (codec, size) in [
            (mss_audio::AudioCodec::Ac3, 1792),
            (mss_audio::AudioCodec::Eac3, 1024),
        ] {
            let mut encoder = BitstreamEncoder::spawn(codec).unwrap();
            let mut frames = Vec::new();
            // One second of 5 ms units, paced as the capture delivers them.
            for unit in 0..200u64 {
                frames.extend(encoder.encode(unit * 5_000_000, vec![0; 240 * 12]).unwrap());
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            // ffmpeg starts within a few hundred milliseconds; PCM before that is dropped.
            assert!(frames.len() >= 8, "{codec:?}: {} frames", frames.len());
            for (_, frame) in &frames {
                assert_eq!(frame.len(), size);
                assert_eq!(frame[..2], [0x0b, 0x77]);
            }
            // 32 ms apart, or more where ffmpeg was still starting and PCM was dropped.
            assert_eq!(frames[0].0, 0);
            assert!(frames.windows(2).all(|w| w[1].0 >= w[0].0 + 32_000_000));
            assert!(frames.last().unwrap().0 < 1_000_000_000);
        }
    }
}
