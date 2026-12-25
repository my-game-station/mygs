//! Mid-session codec fallback: when the encoder or the receiver's decoder fails, the stream
//! steps down (AV1 to HEVC to H.264, then hardware to software) instead of ending.
use anyhow::Result;
use mss_media::{Encoder, VideoCodec, VideoConfig, VideoContainer};
use std::time::{Duration, Instant};

/// At most one step in this time, so a step that fails too is not chased down the ladder.
pub const INTERVAL: Duration = Duration::from_secs(10);

/// Whether a step may run now, `last` being the previous step of this session.
pub fn due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= INTERVAL)
}

fn rank(codec: VideoCodec) -> u8 {
    match codec {
        VideoCodec::H264 => 0,
        VideoCodec::Hevc => 1,
        VideoCodec::Av1 => 2,
    }
}

/// `video` with another codec and encoder, keeping its container family.
pub fn with_codec(video: &VideoConfig, codec: VideoCodec, encoder: Encoder) -> VideoConfig {
    let mut next = video.clone();
    next.codec = codec;
    next.encoder = encoder;
    // A step down is for compatibility: the receiver listed 4:4:4 for the old codec only.
    next.chroma_444 = false;
    next.container = if matches!(
        video.container,
        VideoContainer::AnnexB | VideoContainer::Obu
    ) {
        crate::quality::clocked_container(codec)
    } else {
        codec.container()
    };
    next
}

/// The candidates below `video`, best first: lower codecs on the same encoder, then software
/// (cheapest codec first). Only codecs the receiver plays; HDR and ten-bit SDR never reach H.264.
pub fn ladder(video: &VideoConfig, codecs: &[VideoCodec]) -> Vec<VideoConfig> {
    let ten_bit = video.hdr || video.ten_bit;
    let playable =
        |codec: &VideoCodec| codecs.contains(codec) && !(ten_bit && *codec == VideoCodec::H264);
    let mut out: Vec<_> = [VideoCodec::Hevc, VideoCodec::H264]
        .into_iter()
        .filter(|&codec| rank(codec) < rank(video.codec) && playable(&codec))
        .map(|codec| with_codec(video, codec, video.encoder.clone()))
        .collect();
    if video.encoder != Encoder::Software {
        out.extend(
            [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1]
                .into_iter()
                .filter(playable)
                .map(|codec| with_codec(video, codec, Encoder::Software)),
        );
    }
    out
}

/// One step: the first candidate the probe accepts, with the encoder it settled on.
pub fn step(
    video: &VideoConfig,
    codecs: &[VideoCodec],
    probe: impl Fn(&VideoConfig) -> Result<Encoder>,
) -> Option<VideoConfig> {
    ladder(video, codecs)
        .into_iter()
        .find_map(|mut candidate| match probe(&candidate) {
            Ok(encoder) => {
                candidate.encoder = encoder;
                Some(candidate)
            }
            Err(error) => {
                mygs_library::log::line(
                    "video",
                    &format!(
                        "codec fallback skips {:?} {:?}: {error:#}",
                        candidate.codec, candidate.encoder
                    ),
                );
                None
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use VideoCodec::{Av1, H264, Hevc};

    fn video(codec: VideoCodec, encoder: Encoder) -> VideoConfig {
        with_codec(
            &VideoConfig {
                container: VideoContainer::AnnexB,
                ..Default::default()
            },
            codec,
            encoder,
        )
    }

    fn steps(ladder: &[VideoConfig]) -> Vec<(VideoCodec, Encoder)> {
        ladder
            .iter()
            .map(|v| (v.codec, v.encoder.clone()))
            .collect()
    }

    #[test]
    fn ladder_steps_codecs_down_then_to_software() {
        let all = [H264, Hevc, Av1];
        assert_eq!(
            steps(&ladder(&video(Av1, Encoder::Nvenc), &all)),
            [
                (Hevc, Encoder::Nvenc),
                (H264, Encoder::Nvenc),
                (H264, Encoder::Software),
                (Hevc, Encoder::Software),
                (Av1, Encoder::Software),
            ]
        );
        let lower = ladder(&video(Av1, Encoder::Nvenc), &all);
        assert_eq!(lower[0].container, VideoContainer::AnnexB);
        assert_eq!(
            with_codec(&video(H264, Encoder::Nvenc), Av1, Encoder::Nvenc).container,
            VideoContainer::Obu
        );
        // Only what the receiver plays.
        assert_eq!(
            steps(&ladder(&video(Av1, Encoder::Nvenc), &[Av1, H264])),
            [
                (H264, Encoder::Nvenc),
                (H264, Encoder::Software),
                (Av1, Encoder::Software)
            ]
        );
        // The bottom: software H.264 has nowhere to go.
        assert!(ladder(&video(H264, Encoder::Software), &all).is_empty());
    }

    #[test]
    fn hdr_never_steps_to_h264() {
        let mut hdr = video(Av1, Encoder::Nvenc);
        hdr.hdr = true;
        assert_eq!(
            steps(&ladder(&hdr, &[H264, Hevc, Av1])),
            [
                (Hevc, Encoder::Nvenc),
                (Hevc, Encoder::Software),
                (Av1, Encoder::Software)
            ]
        );
        let mut hevc = video(Hevc, Encoder::Software);
        hevc.hdr = true;
        assert!(ladder(&hevc, &[H264, Hevc]).is_empty());
    }

    #[test]
    fn a_failing_fake_encoder_is_skipped_to_the_next_rung() {
        // The fake encoder refuses every hardware codec: one step lands on software H.264.
        let fake = |v: &VideoConfig| {
            if v.encoder == Encoder::Software {
                Ok(Encoder::Software)
            } else {
                anyhow::bail!("fake {:?} encoder failed", v.codec)
            }
        };
        let next = step(&video(Av1, Encoder::Nvenc), &[H264, Hevc, Av1], fake).unwrap();
        assert_eq!((next.codec, next.encoder), (H264, Encoder::Software));
        // The probe's settled encoder replaces Auto.
        let next = step(&video(Hevc, Encoder::Auto), &[H264, Hevc], |_| {
            Ok(Encoder::Qsv)
        })
        .unwrap();
        assert_eq!((next.codec, next.encoder), (H264, Encoder::Qsv));
        assert!(step(&video(H264, Encoder::Software), &[H264], fake).is_none());
        assert!(
            step(
                &video(Av1, Encoder::Nvenc),
                &[H264, Hevc, Av1],
                |_| anyhow::bail!("no")
            )
            .is_none()
        );
    }

    #[test]
    fn at_most_one_step_per_interval() {
        let now = Instant::now();
        assert!(due(None, now));
        assert!(!due(Some(now), now + Duration::from_secs(9)));
        assert!(due(Some(now), now + INTERVAL));
    }
}
