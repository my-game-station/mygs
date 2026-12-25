//! Build list row 59 (`hosting.min_frame_rate`): on a still screen the compositor may stop
//! sending frames, so the last frame is sent again after `QUIET` without a new one. The
//! decoder, rate control and stats then stay fed.
use gst::prelude::*;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Silence that means a still screen. It is longer than the frame time of a game at 20 FPS
/// (50 ms), so a slow game's new frames are never replaced by repeats, and with the half
/// interval poll the gap stays under the receiver's 100 ms stall mark.
const QUIET: Duration = Duration::from_millis(58);

pub(crate) struct StillFrames {
    interval: Duration,
    last: Mutex<Option<Last>>,
}

struct Last {
    buffer: gst::Buffer,
    pts: u64,
    at: Instant,
    repeat: bool,
}

impl StillFrames {
    pub(crate) fn new(fps: u32) -> Arc<Self> {
        Arc::new(Self {
            // Three frame times on a stream slower than 52 FPS.
            interval: QUIET.max(Duration::from_secs(3) / fps.max(1)),
            last: Mutex::new(None),
        })
    }

    /// Pushes a new frame. The encoder input stays strictly increasing: a frame no later than
    /// the frame before it is dropped, and one no later than a repeat already sent (its PTS
    /// is capture time, the repeat's is arrival time) is stamped just after the repeat.
    pub(crate) fn push_fresh(&self, buffer: gst::Buffer, source: &gst_app::AppSrc) {
        let mut last = self.last.lock().unwrap();
        if let Some(fresh) = Self::fresh(&mut last, buffer, Instant::now()) {
            let _ = source.push_buffer(fresh);
        }
    }

    fn fresh(
        last: &mut Option<Last>,
        mut buffer: gst::Buffer,
        now: Instant,
    ) -> Option<gst::Buffer> {
        let mut pts = buffer.pts()?.nseconds();
        match last.as_ref() {
            Some(l) if pts <= l.pts && l.repeat => {
                pts = l.pts + 1;
                let stamp = Some(gst::ClockTime::from_nseconds(pts));
                let buffer = buffer.make_mut();
                buffer.set_pts(stamp);
                if buffer.dts().is_some() {
                    buffer.set_dts(stamp);
                }
            }
            Some(l) if pts <= l.pts => return None,
            _ => {}
        }
        *last = Some(Last {
            buffer: buffer.clone(),
            pts,
            at: now,
            repeat: false,
        });
        Some(buffer)
    }

    /// The repeat of the last frame when none arrived for the interval, stamped with the
    /// time that passed since the frame it repeats.
    fn due(&self, last: &mut Option<Last>, now: Instant) -> Option<gst::Buffer> {
        let last = last.as_mut()?;
        let waited = now.checked_duration_since(last.at)?;
        if waited < self.interval {
            return None;
        }
        let pts = last.pts + waited.as_nanos() as u64;
        let mut repeat = last.buffer.copy();
        {
            let repeat = repeat.make_mut();
            repeat.set_pts(gst::ClockTime::from_nseconds(pts));
            repeat.set_dts(gst::ClockTime::from_nseconds(pts));
        }
        last.pts = pts;
        last.at = now;
        last.repeat = true;
        Some(repeat)
    }

    /// Checks twice per interval until the source element is gone.
    pub(crate) fn spawn(self: Arc<Self>, source: &gst_app::AppSrc) {
        let weak = source.downgrade();
        std::thread::spawn(move || {
            while let Some(source) = weak.upgrade() {
                {
                    let mut last = self.last.lock().unwrap();
                    if let Some(repeat) = self.due(&mut last, Instant::now()) {
                        let _ = source.push_buffer(repeat);
                    }
                }
                drop(source);
                std::thread::sleep(self.interval / 2);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(pts_ms: u64) -> gst::Buffer {
        let mut buffer = gst::Buffer::new();
        buffer
            .get_mut()
            .unwrap()
            .set_pts(gst::ClockTime::from_mseconds(pts_ms));
        buffer
    }

    #[test]
    fn repeats_only_after_a_silence_no_game_frame_time_reaches() {
        gst::init().unwrap();
        // 60 and 120 FPS streams wait the same 58 ms; a slow stream waits three frame times.
        assert_eq!(StillFrames::new(120).interval, QUIET);
        assert_eq!(StillFrames::new(30).interval, Duration::from_millis(100));
        let still = StillFrames::new(60);
        assert_eq!(still.interval, QUIET);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut last = None;
        assert!(StillFrames::fresh(&mut last, frame(1000), start).is_some());
        // A 30 FPS game, and a 20 FPS one a few ms late, get no repeat between frames.
        assert!(still.due(&mut last, at(36)).is_none());
        assert!(still.due(&mut last, at(55)).is_none());
        let repeat = still.due(&mut last, at(60)).unwrap();
        assert_eq!(repeat.pts(), Some(gst::ClockTime::from_mseconds(1060)));
        assert!(still.due(&mut last, at(100)).is_none());
        let second = still.due(&mut last, at(120)).unwrap();
        assert_eq!(second.pts(), Some(gst::ClockTime::from_mseconds(1120)));
        // A new frame captured before the repeat went out is kept, just after the repeat.
        let kept = StillFrames::fresh(&mut last, frame(1110), at(121)).unwrap();
        assert_eq!(
            kept.pts(),
            Some(gst::ClockTime::from_nseconds(1_120_000_001))
        );
        // A frame no later than the real frame before it would move time backward.
        assert!(StillFrames::fresh(&mut last, frame(1115), at(122)).is_none());
        assert!(StillFrames::fresh(&mut last, frame(1130), at(130)).is_some());
        assert!(StillFrames::fresh(&mut last, frame(1130), at(131)).is_none());
    }
}
