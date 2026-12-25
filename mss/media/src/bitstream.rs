//! Dolby bitstream audio for a receiver that passes it through to a sound bar or AV
//! receiver: the ffmpeg encoder plan and the split of its output into sync frames.
//! Written from the AC-3 / E-AC-3 header layout (ETSI TS 102 366); no GPL code.
use crate::CommandPlan;
use anyhow::{Result, ensure};
use std::collections::VecDeque;

/// Samples per channel in one sync frame at 48 kHz (32 ms).
const FRAME_SAMPLES: u64 = 1536;
/// Largest sync frame either format allows.
const MAX_FRAME: usize = 4096;
/// Input timestamps kept while the encoder works (5 ms units: 640 ms).
const MAX_INPUTS: usize = 128;

/// ffmpeg reading 5.1 S16LE 48 kHz PCM (WAVE order) on stdin and writing raw `ac3` or
/// `eac3` sync frames on stdout, flushed per frame.
pub fn audio_bitstream_plan(encoder: &str, bitrate: u32) -> Result<CommandPlan> {
    ensure!(
        matches!(encoder, "ac3" | "eac3") && (192_000..=640_000).contains(&bitrate),
        "unsupported Dolby bitstream"
    );
    let args = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-fflags",
        "nobuffer",
        "-probesize",
        "32",
        "-analyzeduration",
        "0",
        "-f",
        "s16le",
        "-ar",
        "48000",
        "-ch_layout",
        "5.1",
        "-i",
        "pipe:0",
        "-c:a",
        encoder,
        "-b:a",
        &bitrate.to_string(),
        "-flush_packets",
        "1",
        "-f",
        encoder,
        "pipe:1",
    ]
    .map(String::from)
    .to_vec();
    Ok(CommandPlan {
        pipewire: None,
        program: "ffmpeg".into(),
        args,
    })
}

/// Bytes of the sync frame that starts `header`; `None` needs more bytes.
fn frame_len(header: &[u8]) -> Result<Option<usize>> {
    if header.len() < 6 {
        return Ok(None);
    }
    ensure!(header[..2] == [0x0b, 0x77], "Dolby sync word missing");
    let len = if header[5] >> 3 <= 10 {
        // AC-3: sample rate code and frame size code; at 48 kHz a frame is bitrate x 4 bytes.
        const KBPS: [usize; 19] = [
            32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 576, 640,
        ];
        ensure!(header[4] >> 6 == 0, "Dolby frame is not 48 kHz");
        let kbps = KBPS.get(usize::from(header[4] & 0x3f) >> 1);
        kbps.ok_or_else(|| anyhow::anyhow!("invalid AC-3 frame size"))? * 4
    } else {
        // E-AC-3: frame size in 16-bit words, minus one.
        ((usize::from(header[2] & 7) << 8 | usize::from(header[3])) + 1) * 2
    };
    ensure!((8..=MAX_FRAME).contains(&len), "invalid Dolby frame size");
    Ok(Some(len))
}

/// Cuts the encoder's byte stream into sync frames, each with the capture time of its
/// first sample. The encoder's 256-sample priming is not subtracted: sound plays about
/// 5 ms early against the picture, well inside what is noticeable.
#[derive(Default)]
pub struct BitstreamFramer {
    pending: Vec<u8>,
    /// First sample index and capture time of each PCM unit handed to the encoder.
    inputs: VecDeque<(u64, u64)>,
    fed: u64,
    frames: u64,
}
impl BitstreamFramer {
    /// PCM of `samples` per channel captured at `pts_ns` went to the encoder.
    pub fn input(&mut self, pts_ns: u64, samples: u64) {
        if self.inputs.len() == MAX_INPUTS {
            self.inputs.pop_front();
        }
        self.inputs.push_back((self.fed, pts_ns));
        self.fed += samples;
    }
    /// Encoder output in any split; returns the sync frames it completes.
    pub fn output(&mut self, bytes: &[u8]) -> Result<Vec<(u64, Vec<u8>)>> {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(len) = frame_len(&self.pending)? {
            if self.pending.len() < len {
                break;
            }
            let first = self.frames * FRAME_SAMPLES;
            while self.inputs.len() > 1 && self.inputs[1].0 <= first {
                self.inputs.pop_front();
            }
            let (sample, pts) = self.inputs.front().copied().unwrap_or((first, 0));
            let pts = pts + first.saturating_sub(sample) * 1_000_000_000 / 48_000;
            out.push((pts, self.pending.drain(..len).collect()));
            self.frames += 1;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ac3(kbps_code: u8, fill: u8) -> Vec<u8> {
        let mut frame = vec![0x0b, 0x77, 0, 0, kbps_code << 1, 8 << 3];
        let len = frame_len(&frame).unwrap().unwrap();
        frame.resize(len, fill);
        frame
    }
    fn eac3(len: usize, fill: u8) -> Vec<u8> {
        let words = len / 2 - 1;
        let mut frame = vec![0x0b, 0x77, (words >> 8) as u8, words as u8, 0, 16 << 3];
        frame.resize(len, fill);
        frame
    }
    #[test]
    fn the_plan_feeds_five_point_one_pcm_and_writes_raw_frames() {
        let plan = audio_bitstream_plan("ac3", 448_000).unwrap();
        assert_eq!(plan.program, "ffmpeg");
        let args = plan.args.join(" ");
        assert!(args.contains("-f s16le -ar 48000 -ch_layout 5.1 -i pipe:0"));
        assert!(args.ends_with("-c:a ac3 -b:a 448000 -flush_packets 1 -f ac3 pipe:1"));
        assert!(
            audio_bitstream_plan("eac3", 256_000)
                .unwrap()
                .args
                .contains(&"eac3".to_string())
        );
        assert!(audio_bitstream_plan("opus", 256_000).is_err());
        assert!(audio_bitstream_plan("ac3", 64_000).is_err());
    }
    #[test]
    fn frame_sizes_follow_the_headers() {
        // 448 kbps AC-3 at 48 kHz is 1792 bytes, 640 kbps is 2560; E-AC-3 names its own.
        assert_eq!(ac3(15, 0).len(), 1792);
        assert_eq!(ac3(18, 0).len(), 2560);
        assert_eq!(frame_len(&eac3(1024, 0)).unwrap(), Some(1024));
        assert_eq!(frame_len(&[0x0b, 0x77, 0]).unwrap(), None);
        assert!(frame_len(&[0, 0, 0, 0, 0, 0]).is_err());
        // 44.1 kHz and an unknown size code are refused.
        assert!(frame_len(&[0x0b, 0x77, 0, 0, 0x40 | 30, 8 << 3]).is_err());
        assert!(frame_len(&[0x0b, 0x77, 0, 0, 38, 8 << 3]).is_err());
    }
    #[test]
    fn output_in_any_split_becomes_whole_frames_with_capture_times() {
        for frame in [ac3(15, 1), eac3(1024, 1)] {
            let mut framer = BitstreamFramer::default();
            // 5 ms PCM units from 1 s on: 240 samples each.
            for unit in 0..40u64 {
                framer.input(1_000_000_000 + unit * 5_000_000, 240);
            }
            let stream: Vec<u8> = [frame.clone(), frame.clone(), frame.clone()].concat();
            let mut frames = Vec::new();
            for chunk in stream.chunks(700) {
                frames.extend(framer.output(chunk).unwrap());
            }
            assert_eq!(frames.len(), 3);
            assert!(frames.iter().all(|(_, data)| *data == frame));
            // Frame n starts at sample n x 1536: 32 ms apart.
            let times: Vec<u64> = frames.iter().map(|(pts, _)| *pts).collect();
            assert_eq!(times, [1_000_000_000, 1_032_000_000, 1_064_000_000]);
            // A partial frame waits for its tail.
            assert!(framer.output(&frame[..100]).unwrap().is_empty());
            assert_eq!(framer.output(&frame[100..]).unwrap().len(), 1);
        }
    }
    #[test]
    fn a_capture_gap_moves_the_following_frame_times() {
        let frame = ac3(15, 2);
        let mut framer = BitstreamFramer::default();
        for unit in 0..7u64 {
            framer.input(unit * 5_000_000, 240);
        }
        // The capture skipped 100 ms before sample 1680.
        for unit in 7..14u64 {
            framer.input(100_000_000 + unit * 5_000_000, 240);
        }
        let frames = framer.output(&[frame.clone(), frame].concat()).unwrap();
        assert_eq!(frames[0].0, 0);
        // Sample 1536 lies in the unit captured at 30 ms (samples 1440..1680).
        assert_eq!(frames[1].0, 30_000_000 + 96 * 1_000_000_000 / 48_000);
        assert!(framer.output(&[1, 2, 3, 4, 5, 6]).is_err());
    }
    #[test]
    fn the_input_history_is_bounded() {
        let mut framer = BitstreamFramer::default();
        for unit in 0..10_000u64 {
            framer.input(unit, 240);
        }
        assert_eq!(framer.inputs.len(), MAX_INPUTS);
    }
}
