//! Ends a stream whose picture stopped while control is alive, with the reason that names
//! the cause. The host can stop sending on a still screen, so a stream whose audio still
//! arrives is not ended for missing video once a picture showed. With Stream audio off no
//! audio ever arrives, so a shown picture is then never ended for missing video: the QUIC
//! idle timeout and the session health find a dead host.
use mss_transport::CloseReason;
use std::time::{Duration, Instant};

pub const LIMIT: Duration = Duration::from_secs(10);

/// The stream ended by the watchdog, as an error the session result carries.
#[derive(Debug)]
pub struct Ended(pub CloseReason);
impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.advice())
    }
}
impl std::error::Error for Ended {}
/// The id the app reads from `MyGS end reason: <id>`.
pub fn id(reason: CloseReason) -> String {
    serde_json::to_value(reason)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub struct VideoWatchdog {
    counts: [u64; 2],
    video_at: Instant,
    audio_at: Instant,
    decoded: u64,
    decoded_at: Instant,
    seen_video: bool,
    audio_off: bool,
}
impl VideoWatchdog {
    /// `audio_off`: the host sends no audio in this stream.
    pub fn new(now: Instant, audio_off: bool) -> Self {
        Self {
            audio_off,
            counts: [0; 2],
            video_at: now,
            audio_at: now,
            decoded: 0,
            decoded_at: now,
            seen_video: false,
        }
    }
    /// Pictures came out for as long as video came in. A frozen decoder is noticed after a
    /// second, long before the stream ends for it.
    pub fn decoding(&self) -> bool {
        let silent = self.video_at.saturating_duration_since(self.decoded_at);
        self.seen_video && silent < Duration::from_secs(1)
    }
    /// `counts` are the video and audio bytes received so far, `decoded` the frames decoded;
    /// `starting` while the host is still waiting for the game's first picture.
    pub fn check(
        &mut self,
        now: Instant,
        counts: [u64; 2],
        decoded: u64,
        starting: bool,
    ) -> Option<CloseReason> {
        if starting {
            *self = Self {
                counts,
                decoded,
                seen_video: self.seen_video,
                ..Self::new(now, self.audio_off)
            };
            return None;
        }
        if counts[0] != self.counts[0] {
            // After a still screen the picture timer starts again with the video.
            if now.saturating_duration_since(self.video_at) >= LIMIT {
                self.decoded_at = now;
            }
            self.video_at = now;
        }
        if counts[1] != self.counts[1] {
            self.audio_at = now;
        }
        if decoded != self.decoded {
            (self.decoded, self.decoded_at, self.seen_video) = (decoded, now, true);
        }
        self.counts = counts;
        let quiet = |at: Instant| now.saturating_duration_since(at) >= LIMIT;
        let silent = !self.audio_off && quiet(self.audio_at);
        if quiet(self.video_at) && (!self.seen_video || silent) {
            Some(CloseReason::NoVideoPackets)
        } else if quiet(self.decoded_at) && !quiet(self.video_at) {
            Some(CloseReason::NoKeyframe)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(start: Instant, secs: f64) -> Instant {
        start + Duration::from_secs_f64(secs)
    }
    #[test]
    fn no_video_after_the_host_started_is_no_video_packets() {
        let t = Instant::now();
        let mut w = VideoWatchdog::new(t, false);
        // The host waits for the game: never ends.
        assert_eq!(w.check(at(t, 30.0), [0, 0], 0, true), None);
        assert_eq!(w.check(at(t, 39.9), [0, 500], 0, false), None);
        assert_eq!(
            w.check(at(t, 40.0), [0, 900], 0, false),
            Some(CloseReason::NoVideoPackets)
        );
    }
    #[test]
    fn video_that_never_decodes_is_no_keyframe() {
        let t = Instant::now();
        let mut w = VideoWatchdog::new(t, false);
        for s in 1..10 {
            assert_eq!(w.check(at(t, f64::from(s)), [s as u64, 0], 0, false), None);
        }
        assert_eq!(
            w.check(at(t, 10.0), [11, 0], 0, false),
            Some(CloseReason::NoKeyframe)
        );
    }
    #[test]
    fn a_still_screen_with_audio_is_not_ended_but_silence_too_is() {
        let t = Instant::now();
        let mut w = VideoWatchdog::new(t, false);
        assert_eq!(w.check(at(t, 1.0), [10, 10], 1, false), None);
        // Video stops, audio keeps coming.
        for s in 2..30 {
            assert_eq!(
                w.check(at(t, f64::from(s)), [10, 10 + s as u64], 1, false),
                None
            );
        }
        // Audio stops too.
        assert_eq!(w.check(at(t, 38.9), [10, 39], 1, false), None);
        assert_eq!(
            w.check(at(t, 39.0), [10, 39], 1, false),
            Some(CloseReason::NoVideoPackets)
        );
    }
    #[test]
    fn video_resuming_after_a_still_screen_gets_time_to_decode() {
        let t = Instant::now();
        let mut w = VideoWatchdog::new(t, false);
        assert_eq!(w.check(at(t, 1.0), [10, 10], 1, false), None);
        for s in 2..31 {
            assert_eq!(
                w.check(at(t, f64::from(s)), [10, 10 + s as u64], 1, false),
                None
            );
        }
        // New video bytes, not decoded yet.
        assert_eq!(w.check(at(t, 31.0), [20, 41], 1, false), None);
        assert_eq!(w.check(at(t, 40.9), [30, 50], 1, false), None);
        assert_eq!(
            w.check(at(t, 41.0), [31, 51], 1, false),
            Some(CloseReason::NoKeyframe)
        );
    }
    #[test]
    fn a_still_screen_with_audio_off_is_not_ended_but_no_first_picture_is() {
        let t = Instant::now();
        let mut w = VideoWatchdog::new(t, true);
        assert_eq!(
            w.check(at(t, 10.0), [0, 0], 0, false),
            Some(CloseReason::NoVideoPackets)
        );
        let mut w = VideoWatchdog::new(t, true);
        assert_eq!(w.check(at(t, 1.0), [10, 0], 1, false), None);
        for s in 2..60 {
            assert_eq!(w.check(at(t, f64::from(s)), [10, 0], 1, false), None);
        }
        // The game starts again and survives the starting state too.
        assert_eq!(w.check(at(t, 60.0), [10, 0], 1, true), None);
        assert_eq!(w.check(at(t, 90.0), [10, 0], 1, false), None);
    }
    #[test]
    fn a_decoder_works_while_pictures_follow_the_video() {
        let t = Instant::now();
        let mut w = VideoWatchdog::new(t, false);
        assert!(!w.decoding(), "nothing was shown");
        w.check(at(t, 1.0), [10, 0], 0, false);
        assert!(!w.decoding(), "video, no picture yet");
        w.check(at(t, 1.1), [20, 0], 1, false);
        assert!(w.decoding());
        // A still screen or a lost link: no video, so no picture is missing.
        w.check(at(t, 8.0), [20, 9], 1, false);
        assert!(w.decoding());
        // Video comes and the decoder stands still.
        for s in 9..12 {
            w.check(at(t, f64::from(s)), [20 + s as u64, 9], 1, false);
        }
        assert!(!w.decoding());
        w.check(at(t, 12.0), [40, 9], 2, false);
        assert!(w.decoding());
    }
    #[test]
    fn the_end_id_is_the_shared_kebab_id() {
        assert_eq!(id(CloseReason::NoKeyframe), "no-keyframe");
        assert_eq!(id(CloseReason::NoVideoPackets), "no-video-packets");
    }
    #[test]
    fn a_playing_stream_is_never_ended() {
        let t = Instant::now();
        let mut w = VideoWatchdog::new(t, false);
        for s in 1..100u64 {
            assert_eq!(w.check(at(t, s as f64), [s, s], s, false), None);
        }
    }
}
