//! Reference frame invalidation. A receiver's "frames N..M lost" becomes
//! "every frame after this PTS is lost" for the encoder, which repairs from an older
//! reference on the direct NVENC backend and sends an IDR everywhere else. The encoder's
//! recovery point is named back to the receiver by access unit id.
use std::{collections::VecDeque, sync::Mutex};

/// Units remembered: over two seconds at 120 FPS, far more than an encoder holds.
const KEPT: usize = 256;

/// The access units sent on one media route: (id, PTS), oldest first.
#[derive(Default)]
pub(super) struct SentFrames(Mutex<VecDeque<(u64, u64)>>);
impl SentFrames {
    pub(super) fn record(&self, id: u64, pts_ns: u64) {
        let mut sent = self.0.lock().unwrap();
        if sent.len() == KEPT {
            sent.pop_front();
        }
        sent.push_back((id, pts_ns));
    }
    /// A video unit went out on this route.
    pub(super) fn any(&self) -> bool {
        !self.0.lock().unwrap().is_empty()
    }
    /// The PTS of the unit before `first`: the last one the receiver decoded.
    fn pts_before(&self, first: u64) -> Option<u64> {
        let before = first.checked_sub(1)?;
        let sent = self.0.lock().unwrap();
        sent.iter()
            .find(|(id, _)| *id == before)
            .map(|(_, pts)| *pts)
    }
    /// The first unit after `pts_ns`: where the loss a recovery point repairs began.
    pub(super) fn first_after(&self, pts_ns: u64) -> Option<u64> {
        let sent = self.0.lock().unwrap();
        sent.iter()
            .find(|(_, pts)| *pts > pts_ns)
            .map(|(id, _)| *id)
    }
}

/// What a receiver's control message asks of the encoder.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Repair {
    Idr,
    /// Every frame after this PTS is lost at the receiver.
    LostAfter(u64),
}

/// The repair `payload` asks for, or None for another control message. A loss that began
/// before the remembered units (or at the first one) can only be repaired by an IDR.
pub(super) fn repair_for(payload: &[u8], sent: Option<&SentFrames>) -> Option<Repair> {
    if payload.first() == Some(&mss_transport::CONTROL_KEYFRAME) {
        return Some(Repair::Idr);
    }
    let (first, _) = mss_transport::decode_frames_lost(payload)?;
    Some(
        sent.and_then(|sent| sent.pts_before(first))
            .map_or(Repair::Idr, Repair::LostAfter),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mss_transport::{CONTROL_KEYFRAME, encode_frames_lost, encode_metric_keys};

    fn sent() -> SentFrames {
        let sent = SentFrames::default();
        for id in 0..300 {
            sent.record(id, 1000 + id * 10);
        }
        sent
    }

    #[test]
    fn an_old_client_still_gets_keyframes() {
        assert_eq!(
            repair_for(&[CONTROL_KEYFRAME], Some(&sent())),
            Some(Repair::Idr)
        );
        assert_eq!(repair_for(&[CONTROL_KEYFRAME], None), Some(Repair::Idr));
        assert_eq!(
            repair_for(&encode_metric_keys(&[]).unwrap(), Some(&sent())),
            None
        );
        assert_eq!(repair_for(&[], Some(&sent())), None);
    }

    #[test]
    fn lost_frames_name_the_last_decoded_pts_or_fall_back_to_an_idr() {
        let sent = sent();
        // Units 200..=203 lost: the receiver decoded up to unit 199.
        assert_eq!(
            repair_for(&encode_frames_lost(200, 203), Some(&sent)),
            Some(Repair::LostAfter(1000 + 199 * 10))
        );
        // The loss began at the first unit, before the remembered ones or after the last
        // one sent, or no video route exists: only an IDR repairs.
        for (first, last) in [(0, 3), (10, 12), (400, 401)] {
            assert_eq!(
                repair_for(&encode_frames_lost(first, last), Some(&sent)),
                Some(Repair::Idr)
            );
        }
        assert_eq!(
            repair_for(&encode_frames_lost(200, 203), None),
            Some(Repair::Idr)
        );
    }

    #[test]
    fn a_recovery_point_names_the_first_unit_after_the_loss() {
        let sent = sent();
        assert_eq!(sent.first_after(1000 + 199 * 10), Some(200));
        assert_eq!(sent.first_after(1000 + 299 * 10), None);
        // Units older than the remembered ones were sent before the oldest kept.
        assert_eq!(sent.first_after(0), Some(300 - KEPT as u64));
    }
}
