//! Strict producer provenance: never infer validity from a first zero GStreamer PTS.
use anyhow::{Result, ensure};
pub const PRODUCER_ORIGIN: &str = "monotonic-capture-complete-v1";
/// Current supported source-clock tags. Runtime should share this list rather
/// than maintaining another literal gate that can drift from node validation.
pub const SUPPORTED_PRODUCER_ORIGINS: &[&str] = &[PRODUCER_ORIGIN, "monotonic-snapshot-request-v1"];
pub fn is_supported_producer_origin(origin: &str) -> bool {
    SUPPORTED_PRODUCER_ORIGINS.contains(&origin)
}
/// `mygs.capture.present-origin` of a compositor whose buffer DTS is the CLOCK_MONOTONIC
/// arrival of the game commit first exported in that frame (unset when there is none).
pub const PRESENT_ORIGIN: &str = "monotonic-commit-arrival-dts-v1";
/// The game's present time of a producer buffer, from its absolute PTS and DTS. Only a
/// node advertising `PRESENT_ORIGIN` carries one: an older node sets DTS to its PTS.
pub(crate) fn present_arrival(advertised: bool, pts: u64, dts: Option<u64>) -> Option<u64> {
    dts.filter(|&dts| advertised && dts != 0 && dts <= pts)
}

pub fn verify_monotonic_producer(target: &mss_media::OwnedPipeWireTarget) -> Result<()> {
    target.validate()?;
    ensure!(
        target.origin().is_some_and(is_supported_producer_origin),
        "strict common-clock source lacks verified monotonic-capture-complete-v1 producer timestamps; select the private timestamped compositor or explicit legacy mode"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_provenance_api_has_no_stale_publish_tag() {
        assert!(is_supported_producer_origin(PRODUCER_ORIGIN));
        assert!(is_supported_producer_origin(
            "monotonic-snapshot-request-v1"
        ));
        assert!(!is_supported_producer_origin("monotonic-publish-v1"));
        assert!(!is_supported_producer_origin("receive-time"));
    }
    #[test]
    fn present_time_is_the_dts_of_an_advertising_node_only() {
        assert_eq!(present_arrival(true, 1_000, Some(400)), Some(400));
        assert_eq!(present_arrival(true, 1_000, Some(1_000)), Some(1_000));
        // A frame without a new game commit carries no DTS.
        assert_eq!(present_arrival(true, 1_000, None), None);
        // A present after the capture is not a present time.
        assert_eq!(present_arrival(true, 1_000, Some(1_001)), None);
        assert_eq!(present_arrival(true, 1_000, Some(0)), None);
        // An older compositor's DTS equals its PTS: unknown, never zero.
        assert_eq!(present_arrival(false, 1_000, Some(1_000)), None);
        assert_eq!(present_arrival(false, 1_000, Some(400)), None);
    }
}
