//! The receiver offers only modes it can play. The host commits to an encoder
//! before launching the game so capture, the bitstream and the display agree.
use crate::CaptureClockMode;
use anyhow::{Result, ensure};
use mss_capture::EncoderChoice;
use mss_media::encoder_cache::{self, EncoderCache};
use mss_media::{Encoder, VideoCodec, VideoConfig, VideoContainer};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const CAPABILITY: &str = "linux_video_profile_v1";
/// The host reads `VideoOffer::decode`; older hosts refuse unknown offer fields.
pub const DECODE_CAPABILITY: &str = mss_transport::VIDEO_OFFER_DECODE_CAPABILITY;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VideoOffer {
    pub h264: bool,
    pub hevc: bool,
    pub av1: bool,
    /// The receiver allows HDR and its screen can show it. The codec flags above are what it
    /// can play in SDR; the two below what it can play in ten-bit HDR.
    pub hdr: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hdr_hevc: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hdr_av1: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(default)]
    pub adaptive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_tag: Option<u64>,
    /// The receiver wants ten-bit SDR (`streaming.ten_bit_sdr`). Honoured only with Main 10 or
    /// AV1 10-bit decoders (`hdr_hevc`, `hdr_av1`), Gamescope capture and the common clock.
    /// Sent only to hosts listing `mss_transport::TEN_BIT_SDR_CAPABILITY`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ten_bit_sdr: bool,
    /// The receiver wants full-range SDR (`streaming.full_range`). Sent only to hosts listing
    /// `mss_transport::FULL_RANGE_CAPABILITY`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full_range: bool,
    /// The receiver's decoders in brief, for the automatic codec order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode: Option<crate::receiver_caps::DecodeSummary>,
}

impl VideoOffer {
    pub fn from_codecs(codecs: &[VideoCodec], hdr: bool) -> Self {
        Self {
            h264: codecs.contains(&VideoCodec::H264),
            hevc: codecs.contains(&VideoCodec::Hevc),
            av1: codecs.contains(&VideoCodec::Av1),
            hdr,
            hdr_hevc: false,
            hdr_av1: false,
            ten_bit_sdr: false,
            full_range: false,
            bitrate_kbps: None,
            adaptive: false,
            route_tag: None,
            decode: None,
        }
    }

    /// HDR when the receiver, the capture route and an encoder can all carry it, SDR
    /// otherwise: HDR is used when possible and never a reason to refuse a launch.
    pub fn select_allowed(
        self,
        desired: &VideoConfig,
        gpu_only: bool,
        clock: CaptureClockMode,
        learned: Option<u32>,
        hdr_capture: bool,
        probe: impl Fn(&VideoConfig, bool) -> Result<Encoder>,
    ) -> Result<VideoConfig> {
        if self.hdr && hdr_capture && clock == CaptureClockMode::Common {
            let ten_bit = Self {
                h264: false,
                hevc: self.hdr_hevc,
                av1: self.hdr_av1,
                ..self
            };
            match ten_bit.select_seeded(desired, gpu_only, clock, learned, &probe) {
                Ok(video) => return Ok(video),
                Err(error) => mygs_library::log::line(
                    "video",
                    &format!("HDR is not possible for this launch, using SDR: {error:#}"),
                ),
            }
        }
        if self.ten_bit_sdr && !gpu_only && clock == CaptureClockMode::Common {
            let ten_bit = Self {
                hdr: false,
                h264: false,
                hevc: self.hdr_hevc,
                av1: self.hdr_av1,
                ..self
            };
            match ten_bit.select_seeded(desired, gpu_only, clock, learned, &probe) {
                Ok(video) => return Ok(video),
                Err(error) => mygs_library::log::line(
                    "video",
                    &format!(
                        "Ten-bit SDR is not possible for this launch, using eight-bit: {error:#}"
                    ),
                ),
            }
        }
        Self {
            hdr: false,
            ten_bit_sdr: false,
            ..self
        }
        .select_seeded(desired, gpu_only, clock, learned, probe)
    }

    pub fn select(
        self,
        desired: &VideoConfig,
        gpu_only: bool,
        clock: CaptureClockMode,
        probe: impl Fn(&VideoConfig, bool) -> Result<Encoder>,
    ) -> Result<VideoConfig> {
        self.select_seeded(desired, gpu_only, clock, None, probe)
    }

    pub fn select_seeded(
        self,
        desired: &VideoConfig,
        gpu_only: bool,
        clock: CaptureClockMode,
        learned: Option<u32>,
        probe: impl Fn(&VideoConfig, bool) -> Result<Encoder>,
    ) -> Result<VideoConfig> {
        ensure!(
            !self.hdr || clock == CaptureClockMode::Common,
            mss_transport::QualityRefusal::HdrCaptureUnavailable
        );
        ensure!(
            self.bitrate_kbps
                .is_none_or(|b| (1000..=360_000).contains(&b))
                && !(self.adaptive && self.bitrate_kbps.is_some()),
            "invalid video bitrate request"
        );
        let cache = current_encoder_cache();
        self.select_from(
            desired,
            clock,
            gpu_only,
            &backends(desired, gpu_only, cache.as_ref()),
            cache.as_ref(),
            learned,
            probe,
        )
    }

    /// Automatic's codec order and why. AV1 leads only when the receiver decodes it in
    /// hardware and the capability probe encoded it on a hardware backend here; H.264 leads
    /// for a receiver whose every decoder is software. Otherwise: H.264 up to 1440p and 120
    /// fps, HEVC above and for HDR.
    fn codec_order(
        self,
        desired: &VideoConfig,
        av1_verified: bool,
    ) -> ([VideoCodec; 3], &'static str) {
        use VideoCodec::{Av1, H264, Hevc};
        let large =
            u64::from(desired.width) * u64::from(desired.height) > 2560 * 1440 || desired.fps > 120;
        let decode = self.decode.unwrap_or_default();
        let av1_receiver = if self.hdr || self.ten_bit_sdr {
            decode.hdr_av1_hardware
        } else {
            decode.av1_hardware
        };
        if av1_receiver && av1_verified {
            let [first, second] = if self.hdr || self.ten_bit_sdr || large {
                [Hevc, H264]
            } else {
                [H264, Hevc]
            };
            ([Av1, first, second], "AV1 in hardware on both sides")
        } else if self.hdr {
            ([Hevc, Av1, H264], "HDR")
        } else if decode.software {
            ([H264, Hevc, Av1], "software decoder")
        } else if large {
            ([Hevc, Av1, H264], "above 1440p or 120 fps")
        } else {
            ([H264, Hevc, Av1], "up to 1440p")
        }
    }

    /// Why automatic ended on `chosen`'s codec, for the stream stats.
    pub fn codec_reason(self, chosen: &VideoConfig, cache: Option<&EncoderCache>) -> &'static str {
        let hdr = Self {
            hdr: chosen.hdr,
            ..self
        };
        let (order, reason) = hdr.codec_order(
            chosen,
            av1_verified(cache, std::slice::from_ref(&chosen.encoder), chosen.hdr),
        );
        let first = order.into_iter().find(|&c| hdr.offers(c));
        if order.into_iter().filter(|&c| hdr.offers(c)).count() == 1 {
            // A codec chosen on the receiver arrives as the only one offered.
            "the only codec offered"
        } else if first == Some(chosen.codec) {
            reason
        } else {
            "first choice failed the encoder probe"
        }
    }

    fn offers(self, codec: VideoCodec) -> bool {
        let offered = match codec {
            VideoCodec::H264 => self.h264,
            VideoCodec::Hevc => self.hevc,
            VideoCodec::Av1 => self.av1,
        };
        offered && !((self.hdr || self.ten_bit_sdr) && codec == VideoCodec::H264)
    }

    #[allow(clippy::too_many_arguments)]
    fn select_from(
        self,
        desired: &VideoConfig,
        clock: CaptureClockMode,
        gpu_only: bool,
        backends: &[Encoder],
        cache: Option<&EncoderCache>,
        learned: Option<u32>,
        probe: impl Fn(&VideoConfig, bool) -> Result<Encoder>,
    ) -> Result<VideoConfig> {
        // Only H.264 has the receiver's loss recovery, so it goes first, except
        // where H.264 hardware encoders are limited (above 1440p or 120 fps)
        // and for HDR, which H.264 cannot carry.
        let (order, reason) = self.codec_order(
            desired,
            av1_verified(cache, backends, self.hdr || self.ten_bit_sdr),
        );
        mygs_library::log::line(
            "video",
            &format!("automatic codec order {order:?}: {reason}"),
        );
        // Hardware first, then software; within each, codecs in order, then backends.
        let mut candidates = Vec::new();
        for software in [false, true] {
            // Never a codec the receiver did not list.
            for codec in order.into_iter().filter(|&c| self.offers(c)) {
                let mut candidate = desired.clone();
                candidate.hdr = self.hdr;
                candidate.ten_bit = self.ten_bit_sdr && !self.hdr;
                candidate.full_range = self.full_range && !self.hdr;
                candidate.codec = codec;
                candidate.container = if clock == CaptureClockMode::Common {
                    clocked_container(codec)
                } else {
                    codec.container()
                };
                for backend in backends
                    .iter()
                    .filter(|b| matches!(b, Encoder::Software) == software)
                {
                    candidate.encoder = backend.clone();
                    let configured = self.bitrate_kbps.unwrap_or(desired.bitrate_kbps);
                    candidate.bitrate_kbps = configured;
                    if self.adaptive
                        && let Some(seed) = learned
                        && let Some(limit) = mss_capture::live_bitrate_limit(&candidate)
                    {
                        candidate.bitrate_kbps = configured.max(seed).min(limit);
                    }
                    candidates.push(candidate.clone());
                }
            }
        }
        let probe = |video: &VideoConfig, gpu_only| probe(video, gpu_only).map(drop);
        let refusal = mss_transport::QualityRefusal::StreamEncoderUnavailable;
        let mut timed_out = Vec::new();
        let (video, probed) = match mss_capture::choose_encoder(
            candidates.iter().cloned(),
            gpu_only,
            cache,
            |video: &VideoConfig, gpu_only| {
                let result = probe(video, gpu_only);
                if result
                    .as_ref()
                    .is_err_and(|error| error.is::<mss_media::TimedOut>())
                {
                    timed_out.push(video.clone());
                }
                result
            },
        ) {
            EncoderChoice::Chosen { video, probed } => (video, probed),
            EncoderChoice::CertainFailure(error) => {
                mygs_library::log::line("video", &format!("encoder probe failed: {error}"));
                return Err(refusal.into());
            }
        };
        if !probed {
            // HDR and ten-bit need a probed encoder; the eight-bit SDR selection follows.
            ensure!(!self.hdr && !self.ten_bit_sdr, refusal);
            // Every candidate only timed out: on an adaptive offer, prefer one of the same
            // kind with a live bitrate, as for probed ones. No candidate is probed again.
            let software = video.encoder == Encoder::Software;
            let live = timed_out.into_iter().find(|c| {
                self.adaptive
                    && (c.encoder == Encoder::Software) == software
                    && mss_capture::supports_live_bitrate(c)
            });
            return Ok(live.unwrap_or(video));
        }
        if !self.adaptive || mss_capture::supports_live_bitrate(&video) {
            return Ok(video);
        }
        // A fixed bitrate: a later encoder of the same kind with a live bitrate is better,
        // but only one known to work.
        let software = video.encoder == Encoder::Software;
        let at = candidates
            .iter()
            .position(|c| c.codec == video.codec && c.encoder == video.encoder)
            .unwrap_or(candidates.len());
        let live = candidates.into_iter().skip(at + 1).filter(|c| {
            (c.encoder == Encoder::Software) == software && mss_capture::supports_live_bitrate(c)
        });
        Ok(
            match mss_capture::choose_encoder(live, gpu_only, cache, &probe) {
                EncoderChoice::Chosen {
                    video: live,
                    probed: true,
                } => live,
                _ => video,
            },
        )
    }
}

/// The encoders a selection tries, in order.
fn backends(desired: &VideoConfig, gpu_only: bool, cache: Option<&EncoderCache>) -> Vec<Encoder> {
    mss_capture::encoder_candidates(&desired.encoder, gpu_only, cache)
}

/// The capability probe encoded AV1 at this depth on one of `backends` in hardware.
fn av1_verified(cache: Option<&EncoderCache>, backends: &[Encoder], ten_bit: bool) -> bool {
    cache.is_some_and(|c| {
        c.probes.iter().any(|p| {
            p.codec == VideoCodec::Av1
                && p.ten_bit == ten_bit
                && p.outcome == encoder_cache::Outcome::Supported
                && p.encoder != Encoder::Software
                && backends.contains(&p.encoder)
        })
    })
}

/// The encoder capability cache for launches (`hosting.encoder_probe`), set once the
/// background probe has a result valid for this GPU and driver.
static ENCODER_CACHE: std::sync::RwLock<Option<EncoderCache>> = std::sync::RwLock::new(None);

pub fn encoder_cache_path(dir: &Path) -> PathBuf {
    dir.join("encoder-capabilities.json")
}

/// Keep the stored cache when its GPU and driver match, otherwise probe and store a new
/// one. Runs off the launch path; launches use whatever cache is set meanwhile.
pub fn refresh_encoder_cache(
    path: &Path,
    fingerprint: String,
    encoders: &[Encoder],
    budget: Duration,
    probe: impl Fn(&VideoConfig, bool) -> Result<Encoder>,
) -> Result<EncoderCache> {
    let stored = crate::operations::jobs::read(path)
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value::<EncoderCache>(v).ok())
        .filter(|c| c.valid_for(&fingerprint));
    let cache = match stored {
        Some(cache) => cache,
        None => {
            let cache = encoder_cache::run(fingerprint, encoders, Instant::now() + budget, probe);
            crate::operations::jobs::persist(path, &cache)?;
            cache
        }
    };
    *ENCODER_CACHE.write().unwrap_or_else(|e| e.into_inner()) = Some(cache.clone());
    Ok(cache)
}

pub fn current_encoder_cache() -> Option<EncoderCache> {
    ENCODER_CACHE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Clocked capture sends whole access units: OBU temporal units for AV1, Annex-B otherwise.
pub(crate) fn clocked_container(codec: VideoCodec) -> VideoContainer {
    if codec == VideoCodec::Av1 {
        VideoContainer::Obu
    } else {
        VideoContainer::AnnexB
    }
}

/// The owner's host-wide ceiling (`hosting.max_bitrate`, `hosting.max_resolution`), applied on
/// top of every device's own choice. `Default` is no limit and changes nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamLimits {
    /// Most video kbps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_kbps: Option<u32>,
    /// Largest picture; a bigger one shrinks to fit with its shape kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<(u32, u32)>,
}

impl StreamLimits {
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }

    /// From the stored preferences: 0 Mbps and `none` are no limit.
    pub fn from_prefs(max_mbps: i64, resolution: &str) -> Self {
        Self {
            max_kbps: u32::try_from(max_mbps)
                .ok()
                .filter(|m| *m > 0)
                .map(|m| m.saturating_mul(1000)),
            max_size: match resolution {
                "1080p" => Some((1920, 1080)),
                "1440p" => Some((2560, 1440)),
                "2160p" => Some((3840, 2160)),
                _ => None,
            },
        }
    }

    pub fn kbps(self, kbps: u32) -> u32 {
        self.max_kbps.map_or(kbps, |max| kbps.min(max))
    }

    /// The limits one attach plays under. Automatic (no manual rate asked) is also held to
    /// the device's own Maximum bitrate (`streaming.max_bitrate`), so the lower of the two
    /// bounds its ceiling, its start and a remembered route rate. A manual rate ignores the
    /// device's cap, and a receiver that sent none changes nothing.
    pub fn attach(self, caps: &crate::ClientCapabilities) -> Self {
        let device = caps
            .bitrate_kbps
            .is_none()
            .then(|| crate::receiver_caps::max_bitrate_kbps(&caps.receiver_capabilities))
            .flatten();
        Self {
            max_kbps: [self.max_kbps, device].into_iter().flatten().min(),
            ..self
        }
    }

    /// The size scaled down to fit, even sides, the same when it already fits.
    pub fn size(self, (width, height): (u32, u32)) -> (u32, u32) {
        let Some((max_w, max_h)) = self.max_size else {
            return (width, height);
        };
        if width <= max_w && height <= max_h {
            return (width, height);
        }
        let scale = (f64::from(max_w) / f64::from(width)).min(f64::from(max_h) / f64::from(height));
        let side =
            |n: u32, max: u32| ((f64::from(n) * scale / 2.0).round() as u32 * 2).clamp(2, max);
        (side(width, max_w), side(height, max_h))
    }

    pub fn video(self, video: &mut VideoConfig) {
        (video.width, video.height) = self.size((video.width, video.height));
        video.bitrate_kbps = self.kbps(video.bitrate_kbps);
    }

    /// What a receiver asks for: the decoder size it offers and the rate it wants.
    pub fn caps(self, caps: &mut crate::ClientCapabilities) {
        if caps.target_resolution && caps.max_width > 0 && caps.max_height > 0 {
            // The exact size asked is the launch target, scaled with its shape kept.
            (caps.max_width, caps.max_height) =
                self.size((caps.max_width / 2 * 2, caps.max_height / 2 * 2));
        } else if let Some((w, h)) = self.max_size {
            let fit = |n: u32, max: u32| if n == 0 { max } else { n.min(max) };
            (caps.max_width, caps.max_height) = (fit(caps.max_width, w), fit(caps.max_height, h));
        }
        caps.bitrate_kbps = caps.bitrate_kbps.map(|kbps| self.kbps(kbps));
    }
}

/// The video a screen gets when it attaches to the running game, and whether its bitrate
/// adapts during play. The game's codec and HDR mode were fixed at launch (`offer`): an HDR
/// game needs an HDR receiver, an SDR game plays on any.
#[allow(clippy::too_many_arguments)]
pub fn attach_video(
    session: &VideoConfig,
    clock: CaptureClockMode,
    offer: Option<VideoOffer>,
    source_output_changed: bool,
    caps: &crate::ClientCapabilities,
    default_kbps: u32,
    seed: Option<u32>,
    live_limit: impl Fn(&VideoConfig) -> Option<u32>,
) -> Result<(VideoConfig, bool)> {
    use mss_transport::QualityRefusal::StreamResumeMismatch;
    let output =
        crate::StreamTarget::negotiation_capabilities(source_output_changed, session, caps)?;
    ensure!(!session.hdr || caps.hdr, StreamResumeMismatch);
    let mut video = crate::negotiate_video(session, &output)?;
    if let Some(note) = crate::receiver_caps::exceeded(caps.decoders.as_deref(), &video) {
        mygs_library::log::line("video", &note);
    }
    if offer.is_some() {
        ensure!(
            caps.codecs.contains(&session.codec)
                && caps.preferred_codec.is_none_or(|c| c == session.codec),
            StreamResumeMismatch
        );
        video.codec = session.codec;
        video.container = session.container;
        video.hdr = session.hdr;
        video.ten_bit = session.ten_bit;
        video.full_range = session.full_range;
    } else if clock == CaptureClockMode::Common {
        video.container = clocked_container(video.codec);
    }
    // 4K120 ten-bit plays only on a receiver whose decoder report lists it; an
    // older receiver without a report keeps today's behaviour.
    ensure!(
        !(video.is_ten_bit() && crate::receiver_caps::is_4k120(&video))
            || crate::receiver_caps::lists(caps.decoders.as_deref(), &video),
        StreamResumeMismatch
    );
    let mut adaptive = false;
    if caps.adaptive_bitrate && caps.bitrate_kbps.is_none() && clock == CaptureClockMode::Common {
        // Never reuse the last screen's learned or manual target on resume.
        video.bitrate_kbps = default_kbps;
        if let Some(limit) = live_limit(&video) {
            adaptive = true;
            video.bitrate_kbps = match seed {
                Some(seed) => default_kbps.max(seed).min(limit),
                // A new route starts from the picture size instead of the flat default.
                None => {
                    crate::runtime::starting_kbps(video.width, video.height, video.fps, video.hdr)
                        .min(limit)
                }
            };
        }
    }
    Ok((video, adaptive))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    #[test]
    fn host_limits_clamp_bitrate_and_size_and_no_limit_changes_nothing() {
        let none = StreamLimits::default();
        assert!(none.is_none() && StreamLimits::from_prefs(0, "none").is_none());
        assert_eq!(none.kbps(360_000), 360_000);
        assert_eq!(none.size((7680, 4320)), (7680, 4320));
        let limits = StreamLimits::from_prefs(30, "1080p");
        assert_eq!(limits.max_kbps, Some(30_000));
        for (asked, got) in [(8000, 8000), (30_000, 30_000), (80_000, 30_000)] {
            assert_eq!(limits.kbps(asked), got);
        }
        for (asked, got) in [
            ((1280, 720), (1280, 720)),
            ((1920, 1080), (1920, 1080)),
            ((2560, 1440), (1920, 1080)),
            ((3840, 2160), (1920, 1080)),
            ((3440, 1440), (1920, 804)),
            ((1080, 2400), (486, 1080)),
        ] {
            assert_eq!(limits.size(asked), got, "{asked:?}");
        }
        assert_eq!(
            StreamLimits::from_prefs(10, "2160p").max_size,
            Some((3840, 2160))
        );
        let mut video = VideoConfig {
            width: 3840,
            height: 2160,
            bitrate_kbps: 90_000,
            ..Default::default()
        };
        limits.video(&mut video);
        assert_eq!(
            (video.width, video.height, video.bitrate_kbps),
            (1920, 1080, 30_000)
        );
        let mut caps = crate::ClientCapabilities {
            max_width: 3840,
            max_height: 2160,
            bitrate_kbps: Some(60_000),
            ..Default::default()
        };
        limits.caps(&mut caps);
        assert_eq!((caps.max_width, caps.bitrate_kbps), (1920, Some(30_000)));
        // A receiver that sent no rate stays on the host's rate (adaptive max is clamped live).
        let mut open = crate::ClientCapabilities::default();
        limits.caps(&mut open);
        assert_eq!(
            (open.max_width, open.max_height, open.bitrate_kbps),
            (1920, 1080, None)
        );
    }

    #[test]
    fn an_attaching_screen_keeps_the_games_mode_and_adapts_only_on_request() {
        use mss_transport::QualityRefusal::StreamResumeMismatch;
        let session = VideoConfig {
            codec: VideoCodec::Hevc,
            container: VideoContainer::AnnexB,
            hdr: true,
            bitrate_kbps: 30_000,
            ..Default::default()
        };
        let offer = Some(VideoOffer::from_codecs(&[VideoCodec::Hevc], true));
        let mut caps = crate::ClientCapabilities {
            codecs: vec![VideoCodec::H264, VideoCodec::Hevc],
            max_width: 1280,
            max_height: 720,
            adaptive_bitrate: true,
            ..Default::default()
        };
        let attach = |session: &VideoConfig, caps: &crate::ClientCapabilities, seed| {
            attach_video(
                session,
                CaptureClockMode::Common,
                offer,
                false,
                caps,
                12_000,
                seed,
                |_| Some(50_000),
            )
        };
        // An HDR game refuses a receiver that cannot show HDR.
        let refused = attach(&session, &caps, None).unwrap_err();
        assert_eq!(refused.downcast_ref(), Some(&StreamResumeMismatch));
        caps.hdr = true;
        let (video, adaptive) = attach(&session, &caps, Some(80_000)).unwrap();
        assert!(video.hdr && video.codec == VideoCodec::Hevc && adaptive);
        assert_eq!(
            video.bitrate_kbps, 50_000,
            "the learned rate is held to the encoder's limit"
        );
        // An SDR game plays on an HDR-capable receiver, in SDR.
        let sdr = VideoConfig {
            hdr: false,
            ..session.clone()
        };
        assert!(!attach(&sdr, &caps, None).unwrap().0.hdr);
    }

    #[test]
    fn a_4k120_ten_bit_screen_needs_a_report_that_lists_it() {
        use crate::receiver_caps::DecoderReport;
        use mss_transport::QualityRefusal::StreamResumeMismatch;
        let session = VideoConfig {
            codec: VideoCodec::Hevc,
            container: VideoContainer::AnnexB,
            hdr: true,
            width: 3840,
            height: 2160,
            fps: 120,
            ..Default::default()
        };
        let report = |ten_bit, max_fps| DecoderReport {
            codec: VideoCodec::Hevc,
            ten_bit,
            max_width: Some(3840),
            max_height: Some(2160),
            max_fps: Some(max_fps),
            hardware: Some(true),
        };
        let attach = |session: &VideoConfig, decoders: Option<Vec<DecoderReport>>| {
            let caps = crate::ClientCapabilities {
                hdr: true,
                codecs: vec![VideoCodec::Hevc],
                max_width: 3840,
                max_height: 2160,
                max_fps: 120,
                decoders,
                ..Default::default()
            };
            let offer = Some(VideoOffer::from_codecs(&[VideoCodec::Hevc], true));
            attach_video(
                session,
                CaptureClockMode::Common,
                offer,
                false,
                &caps,
                80_000,
                None,
                |_| None,
            )
            .map(|(video, _)| video)
        };
        let refused = |result: Result<VideoConfig>| {
            result.unwrap_err().downcast_ref() == Some(&StreamResumeMismatch)
        };
        // An old receiver without a report: today's offer.
        let video = attach(&session, None).unwrap();
        assert_eq!(
            (video.width, video.height, video.fps, video.hdr),
            (3840, 2160, 120, true)
        );
        // A new receiver listing a ten-bit decoder at 4K120.
        assert!(attach(&session, Some(vec![report(false, 120), report(true, 120)])).is_ok());
        // A new receiver without it: eight-bit only, or ten-bit only up to 60 fps at 4K.
        assert!(refused(attach(&session, Some(vec![report(false, 120)]))));
        assert!(refused(attach(&session, Some(vec![report(true, 60)]))));
        // Only this mode is held to the report: 4K60 HDR and 4K120 SDR are unchanged.
        let four_k60 = VideoConfig {
            fps: 60,
            ..session.clone()
        };
        assert!(attach(&four_k60, Some(vec![report(false, 120)])).is_ok());
        let sdr = VideoConfig {
            hdr: false,
            ..session.clone()
        };
        assert!(attach(&sdr, Some(vec![report(true, 60)])).is_ok());
    }

    #[test]
    fn a_new_route_starts_from_the_picture_and_a_remembered_route_is_unchanged() {
        let caps = crate::ClientCapabilities {
            adaptive_bitrate: true,
            max_width: 3840,
            max_height: 2160,
            max_fps: 60,
            ..Default::default()
        };
        let start = |width, height, seed| {
            let session = VideoConfig {
                width,
                height,
                fps: 60,
                ..Default::default()
            };
            attach_video(
                &session,
                CaptureClockMode::Common,
                None,
                false,
                &caps,
                30_000,
                seed,
                |_| Some(100_000),
            )
            .unwrap()
            .0
            .bitrate_kbps
        };
        assert_eq!(start(1280, 720, None), 6633);
        assert_eq!(start(1920, 1080, None), 14_928);
        assert_eq!(start(3840, 2160, None), 59_718);
        // A remembered route (the TV) starts as before: the default, raised by its rate.
        assert_eq!(start(3840, 2160, Some(12_000)), 30_000);
        assert_eq!(start(1280, 720, Some(45_000)), 45_000);
    }

    #[test]
    fn automatic_is_held_to_the_lower_of_the_hosts_and_the_devices_maximum() {
        let caps = |device: Option<u32>, manual: Option<u32>| crate::ClientCapabilities {
            adaptive_bitrate: manual.is_none(),
            bitrate_kbps: manual,
            max_width: 3840,
            max_height: 2160,
            max_fps: 60,
            receiver_capabilities: device
                .map(|mbps| format!("{}{mbps}", mss_transport::MAX_BITRATE_PREFIX))
                .into_iter()
                .collect(),
            ..Default::default()
        };
        let host = |mbps| StreamLimits::from_prefs(mbps, "none");
        // The bound: none without either, else the lower of the host's and the device's.
        for (host_mbps, device, expected) in [
            (0, None, None),
            (0, Some(50), Some(50_000)),
            (30, None, Some(30_000)),
            (30, Some(50), Some(30_000)),
            (80, Some(50), Some(50_000)),
        ] {
            assert_eq!(
                host(host_mbps).attach(&caps(device, None)).max_kbps,
                expected,
                "host {host_mbps} device {device:?}"
            );
        }
        // A manual rate ignores the device's maximum and keeps the host's.
        let manual = caps(Some(20), Some(60_000));
        assert_eq!(host(0).attach(&manual).kbps(60_000), 60_000);
        assert_eq!(host(30).attach(&manual).kbps(60_000), 30_000);
        // The rate a 4K60 screen attaches at, as `screen_video` bounds it: on a new route
        // (no seed) and on a remembered one.
        let start = |host_mbps, device, seed| {
            let caps = caps(device, None);
            let session = VideoConfig {
                width: 3840,
                height: 2160,
                fps: 60,
                ..Default::default()
            };
            let (video, adaptive) = attach_video(
                &session,
                CaptureClockMode::Common,
                None,
                false,
                &caps,
                30_000,
                seed,
                |_| Some(360_000),
            )
            .unwrap();
            assert!(adaptive);
            host(host_mbps).attach(&caps).kbps(video.bitrate_kbps)
        };
        for (host_mbps, device, new_route, remembered_70) in [
            // An older receiver sends no maximum: only the host's applies.
            (0, None, 59_718, 70_000),
            (30, None, 30_000, 30_000),
            (0, Some(50), 50_000, 50_000),
            (30, Some(50), 30_000, 30_000),
            (80, Some(50), 50_000, 50_000),
            // A maximum above what the picture asks for changes nothing.
            (0, Some(150), 59_718, 70_000),
        ] {
            let case = format!("host {host_mbps} device {device:?}");
            assert_eq!(start(host_mbps, device, None), new_route, "{case}");
            assert_eq!(
                start(host_mbps, device, Some(70_000)),
                remembered_70,
                "{case}"
            );
        }
        // A remembered rate under the maximum starts as before.
        assert_eq!(start(0, Some(50), Some(12_000)), 30_000);
    }

    #[test]
    fn learned_rate_only_raises_the_start() {
        let session = VideoConfig::default();
        let caps = crate::ClientCapabilities {
            adaptive_bitrate: true,
            ..Default::default()
        };
        for (seed, expected) in [(12_000, 30_000), (40_000, 40_000), (80_000, 50_000)] {
            let (video, adaptive) = attach_video(
                &session,
                CaptureClockMode::Common,
                None,
                false,
                &caps,
                30_000,
                Some(seed),
                |_| Some(50_000),
            )
            .unwrap();
            assert!(adaptive);
            assert_eq!(video.bitrate_kbps, expected);
        }
    }

    #[test]
    fn manual_bitrate_has_no_adapter() {
        let caps = crate::ClientCapabilities {
            adaptive_bitrate: false,
            bitrate_kbps: Some(9000),
            ..Default::default()
        };
        let (video, adaptive) = attach_video(
            &VideoConfig::default(),
            CaptureClockMode::Common,
            None,
            false,
            &caps,
            30_000,
            Some(80_000),
            |_| panic!("manual bitrate does not query live bitrate support"),
        )
        .unwrap();
        assert!(!adaptive);
        assert_eq!(video.bitrate_kbps, 9000);
    }

    #[test]
    fn quality_refusals_round_trip_and_keep_contract_categories() {
        for exit in 80..=85 {
            let reason = mss_transport::QualityRefusal::from_exit(Some(exit)).unwrap();
            let value = reason.wire();
            let category =
                mygs_store_contract::codes::category(value["code"].as_str().unwrap()).unwrap();
            assert_eq!(serde_json::to_value(category).unwrap(), value["category"]);
            assert_eq!(
                mss_transport::QualityRefusal::from_wire(&value),
                Some(reason)
            );
        }
        let failure = VideoOffer::from_codecs(&[VideoCodec::Av1], false)
            .select(
                &VideoConfig {
                    encoder: Encoder::Software,
                    ..Default::default()
                },
                false,
                CaptureClockMode::Common,
                |_, _| bail!("private encoder diagnostic"),
            )
            .unwrap_err();
        assert_eq!(
            failure.downcast_ref::<mss_transport::QualityRefusal>(),
            Some(&mss_transport::QualityRefusal::StreamEncoderUnavailable)
        );
        assert!(!failure.to_string().contains("private"));
        // A probe that only timed out is no refusal: the mode launches unprobed.
        let select = |codecs: &[VideoCodec]| {
            VideoOffer::from_codecs(codecs, false).select(
                &VideoConfig {
                    encoder: Encoder::Software,
                    ..Default::default()
                },
                false,
                CaptureClockMode::Common,
                |video, _| match video.codec {
                    VideoCodec::Hevc => bail!("no encoder"),
                    _ => Err(mss_media::TimedOut("encoder probe timed out").into()),
                },
            )
        };
        assert_eq!(select(&[VideoCodec::Av1]).unwrap().codec, VideoCodec::Av1);
        let mixed = select(&[VideoCodec::Hevc, VideoCodec::H264]).unwrap();
        assert_eq!(mixed.codec, VideoCodec::H264);
    }
    #[test]
    fn automatic_prefers_hardware_and_respects_manual_selection() {
        let select = |offer: VideoOffer| {
            offer.select_from(
                &VideoConfig::default(),
                CaptureClockMode::Common,
                false,
                &[Encoder::Nvenc, Encoder::Software],
                None,
                None,
                |v, _| {
                    ensure!(
                        v.codec != VideoCodec::Av1 || v.encoder == Encoder::Software,
                        "no AV1 hardware"
                    );
                    Ok(v.encoder.clone())
                },
            )
        };
        let both = VideoOffer::from_codecs(&[VideoCodec::Av1, VideoCodec::Hevc], false);
        let chosen = select(both).unwrap();
        assert_eq!(
            (chosen.codec, chosen.encoder),
            (VideoCodec::Hevc, Encoder::Nvenc)
        );
        assert_eq!(
            select(VideoOffer::from_codecs(&[VideoCodec::Av1], false))
                .unwrap()
                .container,
            VideoContainer::Obu
        );
    }
    #[test]
    #[ignore = "requires GStreamer x264enc for live software bitrate"]
    fn automatic_launch_qualifies_at_the_learned_rate() {
        let desired = VideoConfig {
            encoder: Encoder::Software,
            bitrate_kbps: 30_000,
            ..Default::default()
        };
        let mut offer = VideoOffer::from_codecs(&[VideoCodec::H264], false);
        offer.adaptive = true;
        offer.route_tag = Some(15);
        for (seed, expected) in [(12_000, 30_000), (40_000, 40_000)] {
            let mode = offer
                .select_seeded(
                    &desired,
                    false,
                    CaptureClockMode::Common,
                    Some(seed),
                    |v, _| {
                        assert_eq!(v.bitrate_kbps, expected);
                        Ok(v.encoder.clone())
                    },
                )
                .unwrap();
            assert_eq!(mode.bitrate_kbps, expected);
        }
        assert_eq!(desired.bitrate_kbps, 30_000);
    }
    #[test]
    fn manual_rate_and_legacy_offers_do_not_use_learned_route_rates() {
        let desired = VideoConfig {
            encoder: Encoder::Software,
            bitrate_kbps: 8000,
            ..Default::default()
        };
        for manual in [None, Some(5000)] {
            let mut offer = VideoOffer::from_codecs(&[VideoCodec::H264], false);
            offer.bitrate_kbps = manual;
            assert!(
                serde_json::to_value(offer)
                    .unwrap()
                    .get("route_tag")
                    .is_none()
            );
            let expected = manual.unwrap_or(8000);
            let mode = offer
                .select_seeded(
                    &desired,
                    false,
                    CaptureClockMode::Common,
                    Some(20000),
                    |v, _| {
                        assert_eq!(v.bitrate_kbps, expected);
                        Ok(v.encoder.clone())
                    },
                )
                .unwrap();
            assert_eq!(mode.bitrate_kbps, expected);
        }
    }
    #[test]
    fn automatic_codec_order_follows_the_picture_and_hdr() {
        let all = [VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264];
        let pick = |width, height, fps, hdr| {
            let desired = VideoConfig {
                width,
                height,
                fps,
                ..Default::default()
            };
            let mode = VideoOffer::from_codecs(&all, hdr)
                .select_from(
                    &desired,
                    CaptureClockMode::Common,
                    false,
                    &[Encoder::Nvenc, Encoder::Software],
                    None,
                    None,
                    |v, _| Ok(v.encoder.clone()),
                )
                .unwrap();
            assert_eq!(mode.encoder, Encoder::Nvenc);
            mode.codec
        };
        assert_eq!(pick(1920, 1080, 60, false), VideoCodec::H264);
        assert_eq!(pick(2560, 1440, 120, false), VideoCodec::H264);
        assert_eq!(pick(3840, 2160, 60, false), VideoCodec::Hevc);
        assert_eq!(pick(1920, 1080, 144, false), VideoCodec::Hevc);
        assert_eq!(pick(1920, 1080, 60, true), VideoCodec::Hevc);
    }
    #[test]
    fn automatic_codec_order_by_capability_keeps_todays_cases() {
        use crate::receiver_caps::DecodeSummary;
        use VideoCodec::{Av1, H264, Hevc};
        use mss_media::encoder_cache::{Outcome, Probe, VERSION};
        let cache = |av1| EncoderCache {
            version: VERSION,
            fingerprint: "gpu".into(),
            probes: vec![Probe {
                encoder: Encoder::Nvenc,
                codec: Av1,
                ten_bit: false,
                outcome: av1,
            }],
        };
        let hw_av1 = Some(DecodeSummary {
            av1_hardware: true,
            ..Default::default()
        });
        let software = Some(DecodeSummary {
            software: true,
            ..Default::default()
        });
        let all = [Av1, Hevc, H264];
        // (size, hdr, receiver codecs, decode summary, AV1 probe) -> codec, reason.
        #[allow(clippy::type_complexity)]
        let table: [((u32, u32, u32), bool, &[VideoCodec], _, _, _, &str); 13] = [
            (
                (1920, 1080, 60),
                false,
                &all,
                None,
                None,
                H264,
                "up to 1440p",
            ),
            (
                (2560, 1440, 120),
                false,
                &all,
                None,
                None,
                H264,
                "up to 1440p",
            ),
            (
                (3840, 2160, 60),
                false,
                &all,
                None,
                None,
                Hevc,
                "above 1440p or 120 fps",
            ),
            (
                (1920, 1080, 144),
                false,
                &all,
                None,
                None,
                Hevc,
                "above 1440p or 120 fps",
            ),
            ((1920, 1080, 60), true, &all, None, None, Hevc, "HDR"),
            // An NVENC host without AV1 encode and a hardware HEVC receiver at 4K.
            (
                (3840, 2160, 60),
                false,
                &[Hevc, H264],
                None,
                Some(Outcome::Unsupported),
                Hevc,
                "above 1440p or 120 fps",
            ),
            (
                (3840, 2160, 60),
                false,
                &all,
                hw_av1,
                Some(Outcome::Unsupported),
                Hevc,
                "above 1440p or 120 fps",
            ),
            // AV1 hardware on the receiver alone, or a probe that never ran: today's rule.
            (
                (3840, 2160, 60),
                false,
                &all,
                hw_av1,
                None,
                Hevc,
                "above 1440p or 120 fps",
            ),
            (
                (1920, 1080, 60),
                false,
                &all,
                hw_av1,
                Some(Outcome::Unknown),
                H264,
                "up to 1440p",
            ),
            // Both sides in hardware and verified.
            (
                (3840, 2160, 60),
                false,
                &all,
                hw_av1,
                Some(Outcome::Supported),
                Av1,
                "AV1 in hardware on both sides",
            ),
            (
                (1920, 1080, 60),
                false,
                &all,
                hw_av1,
                Some(Outcome::Supported),
                Av1,
                "AV1 in hardware on both sides",
            ),
            // A software receiver gets the cheapest decode; HDR still needs HEVC.
            (
                (3840, 2160, 60),
                false,
                &all,
                software,
                None,
                H264,
                "software decoder",
            ),
            ((3840, 2160, 60), true, &all, software, None, Hevc, "HDR"),
        ];
        for ((width, height, fps), hdr, codecs, decode, av1, codec, reason) in table {
            let desired = VideoConfig {
                width,
                height,
                fps,
                ..Default::default()
            };
            let mut offer = VideoOffer::from_codecs(codecs, hdr);
            offer.hdr_hevc = hdr;
            offer.decode = decode;
            let cache = av1.map(cache);
            let mode = offer
                .select_from(
                    &desired,
                    CaptureClockMode::Common,
                    false,
                    &[Encoder::Nvenc, Encoder::Software],
                    cache.as_ref(),
                    None,
                    |v, _| Ok(v.encoder.clone()),
                )
                .unwrap();
            let case = format!("{width}x{height}@{fps} hdr={hdr} {decode:?} {av1:?}");
            assert_eq!(
                (mode.codec, &mode.encoder),
                (codec, &Encoder::Nvenc),
                "{case}"
            );
            assert_eq!(offer.codec_reason(&mode, cache.as_ref()), reason, "{case}");
        }
        // Automatic never picks a codec the receiver did not list, verified or not.
        let mut offer = VideoOffer::from_codecs(&[Hevc, H264], false);
        offer.decode = hw_av1;
        let cache = cache(Outcome::Supported);
        let mode = offer
            .select_from(
                &VideoConfig::default(),
                CaptureClockMode::Common,
                false,
                &[Encoder::Nvenc],
                Some(&cache),
                None,
                |v, _| Ok(v.encoder.clone()),
            )
            .unwrap();
        assert_eq!(mode.codec, H264);
        // A failed first choice says so.
        let failed = offer
            .select_from(
                &VideoConfig::default(),
                CaptureClockMode::Common,
                false,
                &[Encoder::Nvenc],
                None,
                None,
                |v, _| {
                    ensure!(v.codec != H264, "busy");
                    Ok(v.encoder.clone())
                },
            )
            .unwrap();
        assert_eq!(failed.codec, Hevc);
        assert_eq!(
            offer.codec_reason(&failed, None),
            "first choice failed the encoder probe"
        );
        let av1 = VideoConfig {
            codec: Av1,
            ..Default::default()
        };
        assert_eq!(
            VideoOffer::from_codecs(&[Av1], false).codec_reason(&av1, None),
            "the only codec offered"
        );
        // An older receiver's offer has no summary on the wire, and an older host never sees one.
        assert!(serde_json::to_value(offer).unwrap().get("decode").is_some());
        assert!(
            serde_json::to_value(VideoOffer::from_codecs(&[H264], false))
                .unwrap()
                .get("decode")
                .is_none()
        );
    }
    #[test]
    fn qualifying_software_h264_skips_remaining_software_encodes() {
        let offer = VideoOffer::from_codecs(
            &[VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264],
            false,
        );
        let tried = std::cell::RefCell::new(Vec::new());
        let selected = offer
            .select_from(
                &VideoConfig::default(),
                CaptureClockMode::Common,
                false,
                &[Encoder::Nvenc, Encoder::Software],
                None,
                None,
                |video, _| {
                    tried
                        .borrow_mut()
                        .push((video.encoder.clone(), video.codec));
                    ensure!(video.encoder == Encoder::Software, "no hardware encoder");
                    Ok(video.encoder.clone())
                },
            )
            .unwrap();
        assert_eq!(selected.codec, VideoCodec::H264);
        assert_eq!(
            tried.into_inner(),
            vec![
                (Encoder::Nvenc, VideoCodec::H264),
                (Encoder::Nvenc, VideoCodec::Hevc),
                (Encoder::Nvenc, VideoCodec::Av1),
                (Encoder::Software, VideoCodec::H264)
            ]
        );
    }
    #[test]
    fn hdr_is_used_when_possible_and_sdr_is_the_fallback() {
        let mut offer = VideoOffer::from_codecs(&[VideoCodec::H264, VideoCodec::Hevc], true);
        offer.hdr_hevc = true;
        let pick = |offer: VideoOffer, hdr_capture, hdr_encoder: bool| {
            offer
                .select_allowed(
                    &VideoConfig {
                        encoder: Encoder::Software,
                        ..Default::default()
                    },
                    false,
                    CaptureClockMode::Common,
                    None,
                    hdr_capture,
                    |video, _| {
                        ensure!(!video.hdr || hdr_encoder, "no ten-bit encoder");
                        Ok(video.encoder.clone())
                    },
                )
                .unwrap()
        };
        let hdr = pick(offer, true, true);
        assert!(hdr.hdr && hdr.codec == VideoCodec::Hevc);
        // The capture route, the encoder or the receiver's decoder cannot: SDR, no refusal.
        assert!(!pick(offer, false, true).hdr);
        assert!(!pick(offer, true, false).hdr);
        offer.hdr_hevc = false;
        let sdr = pick(offer, true, true);
        assert!(!sdr.hdr && sdr.codec == VideoCodec::H264);
    }
    #[test]
    fn an_unprobed_selection_is_the_first_eight_bit_sdr_mode_not_known_to_fail() {
        let mut offer = VideoOffer::from_codecs(&[VideoCodec::H264, VideoCodec::Hevc], true);
        offer.hdr_hevc = true;
        offer.ten_bit_sdr = true;
        let nvenc = VideoConfig {
            encoder: Encoder::Nvenc,
            ..Default::default()
        };
        let clock = CaptureClockMode::Common;
        let slow = |failed: &'static [VideoCodec]| {
            move |video: &VideoConfig, gpu: bool| -> Result<Encoder> {
                assert!(gpu);
                if failed.contains(&video.codec) {
                    bail!("no session");
                }
                Err(mss_media::TimedOut("encoder probe timed out").into())
            }
        };
        // HDR and ten-bit need a probed encoder: every probe timing out gives eight-bit SDR.
        let video = offer
            .select_allowed(&nvenc, true, clock, None, true, slow(&[]))
            .unwrap();
        assert!(!video.hdr && !video.ten_bit);
        assert_eq!(
            (video.codec, video.encoder),
            (VideoCodec::H264, Encoder::Nvenc)
        );
        // A certain probe failure or a cache-known unsupport is skipped.
        let sdr = VideoOffer::from_codecs(&[VideoCodec::H264, VideoCodec::Hevc], false);
        let unprobed = |cache: Option<&EncoderCache>, failed| {
            sdr.select_from(
                &nvenc,
                clock,
                true,
                &[Encoder::Nvenc],
                cache,
                None,
                slow(failed),
            )
        };
        assert_eq!(
            unprobed(None, &[VideoCodec::H264]).unwrap().codec,
            VideoCodec::Hevc
        );
        let cache = EncoderCache {
            version: encoder_cache::VERSION,
            fingerprint: String::new(),
            probes: vec![encoder_cache::Probe {
                encoder: Encoder::Nvenc,
                codec: VideoCodec::H264,
                ten_bit: false,
                outcome: encoder_cache::Outcome::Unsupported,
            }],
        };
        assert_eq!(unprobed(Some(&cache), &[]).unwrap().codec, VideoCodec::Hevc);
        // Every candidate known to fail: a certain refusal, without a timeout.
        let error = unprobed(Some(&cache), &[VideoCodec::Hevc]).unwrap_err();
        assert!(!error.is::<mss_media::TimedOut>());
        assert_eq!(
            error.downcast_ref(),
            Some(&mss_transport::QualityRefusal::StreamEncoderUnavailable)
        );
    }
    #[test]
    fn an_adaptive_offer_whose_probes_all_time_out_prefers_a_live_bitrate() {
        // Above 1440p HEVC goes first; software HEVC above 100 Mbps has a fixed bitrate,
        // software H.264 (x264enc) a live one. Both only time out.
        let mut offer = VideoOffer::from_codecs(&[VideoCodec::H264, VideoCodec::Hevc], false);
        let desired = VideoConfig {
            width: 3840,
            height: 2160,
            bitrate_kbps: 150_000,
            encoder: Encoder::Software,
            ..Default::default()
        };
        assert!(!mss_capture::supports_live_bitrate(&VideoConfig {
            codec: VideoCodec::Hevc,
            ..desired.clone()
        }));
        let select = |offer: VideoOffer| {
            offer
                .select_from(
                    &desired,
                    CaptureClockMode::Common,
                    false,
                    &[Encoder::Software],
                    None,
                    None,
                    |_, _| Err(mss_media::TimedOut("encoder probe timed out").into()),
                )
                .unwrap()
                .codec
        };
        assert_eq!(select(offer), VideoCodec::Hevc);
        offer.adaptive = true;
        assert_eq!(select(offer), VideoCodec::H264);
    }
    #[test]
    fn ten_bit_sdr_and_full_range_follow_the_offer_and_fall_back() {
        let pick = |offer: VideoOffer, capture, encoder_ten_bit: bool| {
            offer
                .select_allowed(
                    &VideoConfig {
                        encoder: Encoder::Software,
                        ..Default::default()
                    },
                    capture,
                    CaptureClockMode::Common,
                    None,
                    false,
                    |video, _| {
                        ensure!(!video.ten_bit || encoder_ten_bit, "no ten-bit encoder");
                        Ok(video.encoder.clone())
                    },
                )
                .unwrap()
        };
        let mut offer = VideoOffer::from_codecs(&[VideoCodec::H264, VideoCodec::Hevc], false);
        // An old receiver sends neither field: eight-bit limited range, as before.
        let old = pick(offer, false, true);
        assert!(!old.ten_bit && !old.full_range && !old.hdr && old.codec == VideoCodec::H264);
        // Wanted but no Main 10 decoder listed: eight-bit.
        offer.ten_bit_sdr = true;
        assert!(!pick(offer, false, true).ten_bit);
        offer.hdr_hevc = true;
        let ten = pick(offer, false, true);
        assert!(ten.ten_bit && !ten.hdr && ten.codec == VideoCodec::Hevc);
        // GPU capture or an encoder without ten-bit: eight-bit, never a refusal.
        assert!(!pick(offer, true, true).ten_bit);
        assert!(!pick(offer, false, false).ten_bit);
        // Full range is independent of the bit depth.
        offer.full_range = true;
        let full = pick(offer, false, true);
        assert!(full.ten_bit && full.full_range);
        offer.ten_bit_sdr = false;
        let full = pick(offer, false, true);
        assert!(!full.ten_bit && full.full_range);
        // Never on the wire when off.
        let wire =
            serde_json::to_value(VideoOffer::from_codecs(&[VideoCodec::H264], false)).unwrap();
        assert!(wire.get("ten_bit_sdr").is_none() && wire.get("full_range").is_none());
    }
    #[test]
    fn a_fixture_cache_removes_only_definitely_unsupported_codecs() {
        use mss_media::encoder_cache::{Outcome, Probe, VERSION};
        let probe = |codec, ten_bit, outcome| Probe {
            encoder: Encoder::Nvenc,
            codec,
            ten_bit,
            outcome,
        };
        let cache = EncoderCache {
            version: VERSION,
            fingerprint: "gpu".into(),
            probes: vec![
                probe(VideoCodec::Av1, false, Outcome::Unsupported),
                probe(VideoCodec::Av1, true, Outcome::Unsupported),
                probe(VideoCodec::Hevc, true, Outcome::Unknown),
            ],
        };
        let desired = VideoConfig {
            width: 3840,
            height: 2160,
            ..Default::default()
        };
        let pick = |codecs: &[VideoCodec], hdr, cache: Option<EncoderCache>| {
            let mut offer = VideoOffer::from_codecs(codecs, hdr);
            offer.hdr_hevc = hdr;
            offer.hdr_av1 = hdr;
            offer
                .select_from(
                    &desired,
                    CaptureClockMode::Common,
                    false,
                    &[Encoder::Nvenc],
                    cache.as_ref(),
                    None,
                    |v, _| Ok(v.encoder.clone()),
                )
                .unwrap()
        };
        let av1 = [VideoCodec::Av1, VideoCodec::H264];
        assert_eq!(pick(&av1, false, None).codec, VideoCodec::Av1);
        assert_eq!(
            pick(&av1, false, Some(cache.clone())).codec,
            VideoCodec::H264
        );
        // An unknown HEVC Main 10 result keeps the TV's HDR offer.
        let main10 = pick(&[VideoCodec::Hevc], true, Some(cache));
        assert!(main10.hdr && main10.codec == VideoCodec::Hevc);
    }
    #[test]
    fn the_stored_cache_is_reused_until_the_driver_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = encoder_cache_path(&dir.path().join("host"));
        let probes = std::cell::Cell::new(0);
        let refresh = |fingerprint: &str| {
            refresh_encoder_cache(
                &path,
                fingerprint.into(),
                &[Encoder::Nvenc],
                Duration::from_secs(60),
                |v, _| {
                    probes.set(probes.get() + 1);
                    ensure!(v.codec != VideoCodec::Av1, "Codec not supported");
                    Ok(v.encoder.clone())
                },
            )
            .unwrap()
        };
        let first = refresh("driver 1");
        assert_eq!(probes.get(), 5);
        assert_eq!(refresh("driver 1"), first);
        assert_eq!(probes.get(), 5);
        assert_eq!(current_encoder_cache(), Some(first));
        refresh("driver 2");
        assert_eq!(probes.get(), 10);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    #[test]
    fn hdr_refuses_sdr_only_offers_before_game_launch() {
        let offer = VideoOffer::from_codecs(&[VideoCodec::H264], true);
        assert!(
            offer
                .select(
                    &VideoConfig::default(),
                    true,
                    CaptureClockMode::Common,
                    |_, _| panic!("cannot probe SDR for HDR")
                )
                .unwrap_err()
                .is::<mss_transport::QualityRefusal>()
        );
    }
}
