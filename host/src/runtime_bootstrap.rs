//! A complete, recent random-access chain. Over-budget chains are unusable until the next
//! independently decodable AU, but capture and every existing sender continue.
use super::*;
use mss_capture::CapturePacket;

const MAX_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_FRAMES: usize = 64;
const MAX_AGE: Duration = Duration::from_millis(250);
const MAX_SEND_MS: u64 = 350;

#[derive(Default)]
pub(super) struct Cache {
    start: Option<Instant>,
    bytes: usize,
    frames: Vec<Arc<CapturePacket>>,
}

impl Cache {
    pub fn clear(&mut self) {
        self.start = None;
        self.bytes = 0;
        self.frames.clear();
    }

    pub fn record(&mut self, packet: &CapturePacket, now: Instant, codec: VideoCodec) {
        if packet.recovery_after.is_some() && !packet.keyframe {
            // A repair is for a decoder holding older references. Start a fresh chain at the
            // next random-access picture rather than replaying its repair marker on a new lane.
            self.clear();
            return;
        }
        if packet.keyframe {
            self.clear();
            if packet.payload.len() <= MAX_BYTES && is_restart(codec, &packet.payload) {
                self.start = Some(now);
            }
        }
        if self.start.is_some()
            && (!self.fresh(now)
                || self.frames.len() == MAX_FRAMES
                || self.bytes + packet.payload.len() > MAX_BYTES)
        {
            self.clear();
        }
        if self.start.is_some() {
            self.bytes += packet.payload.len();
            self.frames.push(Arc::new(packet.clone()));
        }
    }

    fn fresh(&self, now: Instant) -> bool {
        self.start
            .is_some_and(|start| now.saturating_duration_since(start) <= MAX_AGE)
    }

    pub fn snapshot(&self, now: Instant, wire_kbps: u32) -> Option<Vec<Arc<CapturePacket>>> {
        // Budget up to double the payload for the route's framing and parity.
        let fits_pacer = self.bytes as u64 * 16 <= u64::from(wire_kbps) * MAX_SEND_MS;
        (self.fresh(now) && fits_pacer).then(|| self.frames.clone())
    }
}

fn is_restart(codec: VideoCodec, payload: &[u8]) -> bool {
    use mss_transport::{av1_recovery, h264_recovery, hevc_recovery};
    match codec {
        VideoCodec::H264 => h264_recovery::VideoRecovery::default()
            .accept(payload)
            .is_some(),
        VideoCodec::Hevc => hevc_recovery::is_restart(payload),
        VideoCodec::Av1 => av1_recovery::is_restart(payload),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_expires_after_250_milliseconds() {
        let key = CapturePacket {
            kind: mss_capture::CaptureKind::Video,
            pts_ns: 0,
            keyframe: true,
            recovery_after: None,
            // Minimal H.264 SPS, PPS and IDR slice headers.
            payload: vec![
                0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
            ],
            encode_ns: None,
            capture_ns: None,
            present_to_capture_ns: None,
        };
        let now = Instant::now();
        let mut cache = Cache::default();
        cache.record(&key, now, VideoCodec::H264);
        assert!(
            cache
                .snapshot(now + Duration::from_millis(250), 1000)
                .is_some()
        );
        assert!(
            cache
                .snapshot(now + Duration::from_millis(251), 1000)
                .is_none()
        );
    }
}
