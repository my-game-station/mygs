//! What a receiver's decoders can really play, sent beside the codec list. Every field is
//! optional: an old receiver sends none of it and an old host never reads it.
use mss_media::{VideoCodec, VideoConfig};
use serde::{Deserialize, Serialize};

/// More entries than a device has decoders is not a report.
pub const MAX_REPORTS: usize = 16;

/// One codec's best decode at one bit depth: the largest size, and the highest rate at it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecoderReport {
    pub codec: VideoCodec,
    /// Ten-bit (HDR10) decode; absent is the eight-bit profile.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ten_bit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fps: Option<u32>,
    /// False for a software decoder; absent when the receiver cannot tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware: Option<bool>,
}

/// The reported limit for the codec and bit depth of `video` that it goes past, if the
/// receiver reported one. Only a note for the log: the stream is never changed by it.
pub fn exceeded(reports: Option<&[DecoderReport]>, video: &VideoConfig) -> Option<String> {
    let r = reports?
        .iter()
        .find(|r| r.codec == video.codec && r.ten_bit == video.is_ten_bit())?;
    // The rate is the one at the largest size, as `lists` reads it.
    let over = !lists(Some(std::slice::from_ref(r)), video);
    over.then(|| {
        format!(
            "{:?} {}x{}@{} is past the receiver's reported {:?}x{:?}@{:?}",
            video.codec, video.width, video.height, video.fps, r.max_width, r.max_height, r.max_fps
        )
    })
}

/// 3840x2160 or larger at 120 fps or more: the mode a report must list.
pub fn is_4k120(video: &VideoConfig) -> bool {
    u64::from(video.width) * u64::from(video.height) >= 3840 * 2160 && video.fps >= 120
}

/// Whether the receiver's report lists a decoder for `video`'s codec and bit depth at its
/// size and rate. No report, as from an older receiver, lists everything. A report's rate is
/// the one at its largest size, so it limits only a stream at least that large; sizes compare
/// as pixel counts, as a decoder's limits may be given in portrait.
pub fn lists(reports: Option<&[DecoderReport]>, video: &VideoConfig) -> bool {
    let Some(reports) = reports.filter(|r| !r.is_empty()) else {
        return true;
    };
    let pixels = u64::from(video.width) * u64::from(video.height);
    reports.iter().any(|r| {
        let max = r
            .max_width
            .zip(r.max_height)
            .map(|(w, h)| u64::from(w) * u64::from(h));
        r.codec == video.codec
            && r.ten_bit == video.is_ten_bit()
            && max.is_none_or(|max| pixels <= max)
            && (r.max_fps.is_none_or(|f| video.fps <= f) || max.is_some_and(|max| max > pixels))
    })
}

/// Most slices a receiver may ask for; NVENC takes up to 32, more gains nothing here.
pub const MAX_SLICES: u32 = 16;

/// The `receiver_capabilities` entry naming 4:4:4 decode for `codec`.
pub fn chroma_444_entry(codec: VideoCodec) -> String {
    let name = match codec {
        VideoCodec::H264 => "h264",
        VideoCodec::Hevc => "hevc",
        VideoCodec::Av1 => "av1",
    };
    format!("{}{name}", mss_transport::CHROMA_444_PREFIX)
}

/// The receiver listed 4:4:4 for `codec`. Eight-bit only: ten-bit stays 4:2:0.
pub fn chroma_444(listed: &[String], video: &VideoConfig) -> bool {
    !video.is_ten_bit() && listed.contains(&chroma_444_entry(video.codec))
}

/// Slices per frame a software-decoding receiver asked for; 0, the encoder's own
/// single slice, when it asked nothing. An out-of-range wish is clamped, never refused.
pub fn slices(listed: &[String]) -> u32 {
    listed
        .iter()
        .find_map(|entry| {
            entry
                .strip_prefix(mss_transport::DECODE_SLICES_PREFIX)?
                .parse()
                .ok()
        })
        .map_or(0, |n: u32| n.min(MAX_SLICES))
}

/// The UDP datagram size a receiver takes: its `max-packet-<n>` entry, clamped to
/// what the transport sends, or the standard 1200 when it listed none.
pub fn packet_size(listed: &[String]) -> usize {
    listed
        .iter()
        .find_map(|entry| {
            entry
                .strip_prefix(mss_transport::MAX_PACKET_PREFIX)?
                .parse()
                .ok()
        })
        .map_or(mss_transport::STANDARD_PACKET, |n: usize| {
            n.clamp(mss_transport::MIN_PACKET, mss_transport::LARGE_PACKET)
        })
}

/// The most kbps Automatic bitrate may send this receiver (`streaming.max_bitrate`): its
/// `max-mbps-<n>` entry. None when it listed none (an older receiver, or its row on
/// Automatic) or a value outside 1 to 360.
pub fn max_bitrate_kbps(listed: &[String]) -> Option<u32> {
    listed
        .iter()
        .find_map(|entry| {
            entry
                .strip_prefix(mss_transport::MAX_BITRATE_PREFIX)?
                .parse::<u32>()
                .ok()
        })
        .filter(|mbps| (1..=360).contains(mbps))
        .map(|mbps| mbps * 1000)
}

/// what a receiver listing `media-aead-v1` asks for: whether it wants sealed media
/// on a LAN route too (`media-aead-on`), and the cipher cheapest for both ends. None for a
/// receiver that takes only clear media (an older one, or one set to Off).
pub fn media_aead(listed: &[String]) -> Option<(bool, mss_transport::MediaCipher)> {
    listed
        .iter()
        .any(|c| c == mss_transport::MEDIA_AEAD_CAPABILITY)
        .then(|| {
            (
                listed.iter().any(|c| c == mss_transport::MEDIA_AEAD_ON),
                mss_transport::MediaCipher::pick(listed),
            )
        })
}

/// Reports a host can trust the shape of; an oversized list is dropped.
pub fn valid(reports: &[DecoderReport]) -> bool {
    reports.len() <= MAX_REPORTS
}

/// What the automatic codec order needs from the reports, carried in the launch offer to
/// hosts listing `quality::DECODE_CAPABILITY`. Unknown stays false: today's order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeSummary {
    /// AV1 is decoded in hardware, eight-bit and ten-bit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub av1_hardware: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hdr_av1_hardware: bool,
    /// Every reported decoder is software.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub software: bool,
}

impl DecodeSummary {
    pub fn of(reports: &[DecoderReport]) -> Self {
        let av1 = |ten_bit| {
            reports.iter().any(|r| {
                r.codec == VideoCodec::Av1 && r.ten_bit == ten_bit && r.hardware == Some(true)
            })
        };
        Self {
            av1_hardware: av1(false),
            hdr_av1_hardware: av1(true),
            software: !reports.is_empty() && reports.iter().all(|r| r.hardware == Some(false)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_with_and_without_the_fields() {
        let full: Vec<DecoderReport> = serde_json::from_value(json!([
            {"codec":"hevc","ten_bit":true,"max_width":3840,"max_height":2160,"max_fps":60,"hardware":true}
        ]))
        .unwrap();
        assert_eq!(full[0].max_fps, Some(60));
        assert!(full[0].ten_bit);
        let bare: Vec<DecoderReport> = serde_json::from_value(json!([{"codec":"h264"}])).unwrap();
        assert_eq!(bare[0].max_width, None);
        assert_eq!(bare[0].hardware, None);
        assert!(!bare[0].ten_bit);
        let caps: crate::ClientCapabilities = serde_json::from_value(json!({})).unwrap();
        assert!(caps.decoders.is_none());
        let caps: crate::ClientCapabilities =
            serde_json::from_value(json!({"decoders": [{"codec":"av1"}]})).unwrap();
        assert_eq!(caps.decoders.unwrap().len(), 1);
    }

    #[test]
    fn the_summary_knows_only_what_was_reported() {
        let reports: Vec<DecoderReport> = serde_json::from_value(json!([
            {"codec":"av1","hardware":true},
            {"codec":"hevc","ten_bit":true,"hardware":false},
            {"codec":"h264"}
        ]))
        .unwrap();
        let summary = DecodeSummary::of(&reports);
        assert!(summary.av1_hardware && !summary.hdr_av1_hardware && !summary.software);
        assert_eq!(DecodeSummary::of(&[]), DecodeSummary::default());
        let software: Vec<DecoderReport> =
            serde_json::from_value(json!([{"codec":"h264","hardware":false}])).unwrap();
        assert!(DecodeSummary::of(&software).software);
        assert_eq!(
            serde_json::to_value(DecodeSummary::default()).unwrap(),
            json!({})
        );
    }

    #[test]
    fn a_report_lists_4k120_only_when_a_decoder_covers_it() {
        let video = VideoConfig {
            codec: VideoCodec::Hevc,
            width: 3840,
            height: 2160,
            fps: 120,
            hdr: true,
            ..Default::default()
        };
        assert!(is_4k120(&video));
        assert!(!is_4k120(&VideoConfig {
            fps: 60,
            ..video.clone()
        }));
        let report =
            |v: serde_json::Value| serde_json::from_value::<Vec<DecoderReport>>(v).unwrap();
        // No report, or an empty one: today's behaviour.
        assert!(lists(None, &video));
        assert!(lists(Some(&[]), &video));
        // Listed at the mode, at a larger size (its rate is for that size), or in portrait.
        for listed in [
            json!([{"codec":"hevc","ten_bit":true,"max_width":3840,"max_height":2160,"max_fps":120}]),
            json!([{"codec":"hevc","ten_bit":true,"max_width":4096,"max_height":2304,"max_fps":60}]),
            json!([{"codec":"hevc","ten_bit":true,"max_width":2160,"max_height":3840,"max_fps":120}]),
            json!([{"codec":"hevc","ten_bit":true}]),
        ] {
            assert!(lists(Some(&report(listed.clone())), &video), "{listed}");
        }
        // Eight-bit only, another codec, too small, or too slow at this very size.
        for missing in [
            json!([{"codec":"hevc","max_width":3840,"max_height":2160,"max_fps":120}]),
            json!([{"codec":"av1","ten_bit":true}]),
            json!([{"codec":"hevc","ten_bit":true,"max_width":2560,"max_height":1440,"max_fps":240}]),
            json!([{"codec":"hevc","ten_bit":true,"max_width":3840,"max_height":2160,"max_fps":60}]),
        ] {
            assert!(!lists(Some(&report(missing.clone())), &video), "{missing}");
        }
    }

    #[test]
    fn chroma_and_slices_only_for_a_receiver_that_lists_them() {
        let video = VideoConfig {
            codec: VideoCodec::Hevc,
            ..Default::default()
        };
        let listed = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // An old receiver lists nothing: 4:2:0 and one slice, today's stream.
        assert!(!chroma_444(&[], &video));
        assert_eq!(slices(&[]), 0);
        let new = listed(&["hdr-metadata-v1", "chroma-444-hevc", "decode-slices-4"]);
        assert!(chroma_444(&new, &video));
        assert_eq!(slices(&new), 4);
        // Another codec's entry, or a ten-bit stream, keeps 4:2:0.
        assert!(!chroma_444(&listed(&["chroma-444-h264"]), &video));
        let ten_bit = VideoConfig {
            ten_bit: true,
            ..video.clone()
        };
        assert!(!chroma_444(&new, &ten_bit));
        assert_eq!(slices(&listed(&["decode-slices-99"])), MAX_SLICES);
        assert_eq!(slices(&listed(&["decode-slices-x"])), 0);
    }

    #[test]
    fn packet_size_is_standard_for_an_old_receiver_and_clamped_otherwise() {
        let listed = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(packet_size(&[]), 1200);
        assert_eq!(packet_size(&listed(&["hdr-metadata-v1"])), 1200);
        assert_eq!(packet_size(&listed(&["max-packet-1392"])), 1392);
        assert_eq!(packet_size(&listed(&["max-packet-1000"])), 1000);
        assert_eq!(packet_size(&listed(&["max-packet-9000"])), 1392);
        assert_eq!(packet_size(&listed(&["max-packet-10"])), 900);
        assert_eq!(packet_size(&listed(&["max-packet-x"])), 1200);
    }

    #[test]
    fn the_devices_maximum_bitrate_is_read_only_when_listed_and_in_range() {
        let listed = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // An older receiver, or one whose row is on Automatic, lists none.
        assert_eq!(max_bitrate_kbps(&[]), None);
        assert_eq!(max_bitrate_kbps(&listed(&["hdr-metadata-v1"])), None);
        assert_eq!(max_bitrate_kbps(&listed(&["max-mbps-50"])), Some(50_000));
        assert_eq!(
            max_bitrate_kbps(&listed(&["max-packet-1392", "max-mbps-150"])),
            Some(150_000)
        );
        for bad in ["max-mbps-0", "max-mbps-361", "max-mbps-x", "max-mbps-"] {
            assert_eq!(max_bitrate_kbps(&listed(&[bad])), None, "{bad}");
        }
    }

    #[test]
    fn a_missing_report_or_limit_never_objects() {
        let video = VideoConfig {
            codec: VideoCodec::Hevc,
            width: 3840,
            height: 2160,
            fps: 120,
            ..Default::default()
        };
        assert_eq!(exceeded(None, &video), None);
        let mut report = DecoderReport {
            codec: VideoCodec::Hevc,
            ten_bit: false,
            max_width: None,
            max_height: None,
            max_fps: None,
            hardware: None,
        };
        assert_eq!(exceeded(Some(&[report.clone()]), &video), None);
        report.max_fps = Some(60);
        assert!(exceeded(Some(&[report.clone()]), &video).is_some());
        report.ten_bit = true;
        assert_eq!(exceeded(Some(&[report]), &video), None);
    }

    /// The phone's HEVC Main 10 report, 3840x2160 at 30, plays 2412x1080 at 60: the rate is
    /// the one at the largest size (the host logged "past the receiver's reported" for it).
    #[test]
    fn a_smaller_stream_is_not_past_a_rate_reported_at_the_largest_size() {
        let report = DecoderReport {
            codec: VideoCodec::Hevc,
            ten_bit: true,
            max_width: Some(3840),
            max_height: Some(2160),
            max_fps: Some(30),
            hardware: Some(true),
        };
        let mut video = VideoConfig {
            codec: VideoCodec::Hevc,
            width: 2412,
            height: 1080,
            fps: 60,
            hdr: true,
            ..Default::default()
        };
        assert_eq!(exceeded(Some(std::slice::from_ref(&report)), &video), None);
        (video.width, video.height) = (3840, 2160);
        assert!(exceeded(Some(&[report]), &video).is_some());
    }

    #[test]
    fn media_aead_is_asked_only_by_a_listing_receiver() {
        use mss_transport::{MEDIA_AEAD_CAPABILITY, MEDIA_AEAD_CHACHA, MEDIA_AEAD_ON, MediaCipher};
        let list = |entries: &[&str]| entries.iter().map(|e| e.to_string()).collect::<Vec<_>>();
        assert_eq!(media_aead(&[]), None);
        assert_eq!(media_aead(&list(&[MEDIA_AEAD_ON])), None);
        assert_eq!(
            media_aead(&list(&[MEDIA_AEAD_CAPABILITY])).map(|w| w.0),
            Some(false)
        );
        assert_eq!(
            media_aead(&list(&[
                MEDIA_AEAD_CAPABILITY,
                MEDIA_AEAD_ON,
                MEDIA_AEAD_CHACHA
            ])),
            Some((true, MediaCipher::Chacha20Poly1305))
        );
    }
}
