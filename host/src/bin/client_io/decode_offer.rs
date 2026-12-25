//! Build list 33: the launch offer carries the receiver's decoders in brief
//! (`VideoOffer::decode`) for the host's automatic codec order.
use mygs_host::receiver_caps::{DecodeSummary, DecoderReport};

/// Only to a host listing `video-offer-decode-v1`: older hosts refuse unknown offer fields.
pub fn summary(server: &[String], reports: Option<&[DecoderReport]>) -> Option<DecodeSummary> {
    let listed = server
        .iter()
        .any(|c| c == mygs_host::quality::DECODE_CAPABILITY);
    reports.filter(|_| listed).map(DecodeSummary::of)
}

/// The decoder report's limit: the mode the probe decoded. A watch takes the lead's running
/// size, and a take-over may first take the running stream (Streamscope staged switch), both
/// unknown here; the probed mode is only the size this device wants, so it is no limit then
/// (the wanted size still goes as `max_*`).
pub fn probed_limit(
    watching: bool,
    take_over: bool,
    mode: (u32, u32, u32),
) -> Option<(u32, u32, u32)> {
    (!watching && !take_over).then_some(mode)
}

/// A decoder is hardware when one is installed for the codec and the owner did not choose
/// software decoding.
pub fn hardware(software_chosen: bool, software_only: bool) -> Option<bool> {
    Some(!software_chosen && !software_only)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mss_media::VideoCodec;

    fn report(codec: VideoCodec, hardware: Option<bool>) -> DecoderReport {
        DecoderReport {
            codec,
            ten_bit: false,
            max_width: Some(1920),
            max_height: Some(1080),
            max_fps: Some(60),
            hardware,
        }
    }

    #[test]
    fn only_a_fresh_launch_reports_its_probed_mode_as_the_decoder_limit() {
        let mode = (1920, 1080, 60);
        assert_eq!(probed_limit(false, false, mode), Some(mode));
        // A take-over may first be staged on a larger running stream.
        assert_eq!(probed_limit(false, true, mode), None);
        assert_eq!(probed_limit(true, false, mode), None);
    }

    #[test]
    fn the_summary_goes_only_to_a_host_that_reads_it() {
        let reports = [report(VideoCodec::Av1, hardware(false, false))];
        assert_eq!(summary(&[], Some(&reports)), None);
        let server = vec![mygs_host::quality::DECODE_CAPABILITY.to_owned()];
        assert!(summary(&server, Some(&reports)).unwrap().av1_hardware);
        assert_eq!(summary(&server, None), None);
    }

    #[test]
    fn software_choice_or_no_hardware_decoder_reports_software() {
        assert_eq!(hardware(true, false), Some(false));
        assert_eq!(hardware(false, true), Some(false));
        let reports = [report(VideoCodec::H264, hardware(true, false))];
        let server = vec![mygs_host::quality::DECODE_CAPABILITY.to_owned()];
        assert!(summary(&server, Some(&reports)).unwrap().software);
    }
}
