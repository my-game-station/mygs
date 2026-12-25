//! Independent Linux media process integration. System tools keep their own licenses.
pub mod audio_diagnostics;
pub mod diagnostics;
pub mod encoder_cache;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::process::{Child, ChildStdin, ChildStdout};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Encoder {
    Auto,
    Nvenc,
    Vaapi {
        device: String,
    },
    /// Intel Quick Sync (oneVPL). The runtime picks the Intel device.
    Qsv,
    /// AMD AMF: needs AMD's proprietary runtime, so it is never chosen automatically.
    Amf,
    /// Vulkan Video through GStreamer: the vendor-neutral fallback.
    Vulkan,
    Software,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoSource {
    TestPattern,
    /// In-process capability; deliberately cannot be serialized or supplied by a peer.
    OwnedPipeWire {
        target: OwnedPipeWireTarget,
    },
    /// The host's own screen, shared by the ScreenCast portal (in-process only; the
    /// connection that may see the node travels beside it, never on the wire).
    Desktop {
        node_id: u32,
    },
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    #[default]
    H264,
    Hevc,
    Av1,
}
impl VideoCodec {
    pub fn container(self) -> VideoContainer {
        if self == Self::Av1 {
            VideoContainer::Ivf
        } else {
            VideoContainer::MpegTs
        }
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum VideoContainer {
    #[default]
    MpegTs,
    AnnexB,
    Ivf,
    Obu,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// The exact rate x1000 (59940 for 59.94); used only while it rounds up to `fps`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps_millis: Option<u32>,
    pub bitrate_kbps: u32,
    pub encoder: Encoder,
    pub codec: VideoCodec,
    pub container: VideoContainer,
    /// Require 10-bit BT.2020 PQ capture and encoding.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hdr: bool,
    /// SDR in ten bits: P010 capture and Main 10 / AV1 10-bit, BT.709. Only without `hdr`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ten_bit: bool,
    /// Full-range (0..255) BT.709 SDR instead of the usual limited range.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub full_range: bool,
    /// Full-resolution chroma (4:4:4, eight-bit only): the receiver listed it for the codec.
    /// The capture keeps 4:2:0 where its encoder cannot.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub chroma_444: bool,
    /// The receiver asks for IDR frames when it loses references, so the
    /// encoder may run an open-ended GOP (no periodic keyframe bursts).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub idr_on_request: bool,
    /// Use one frame's share of the bitrate as the encoder buffer.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub frame_cap: bool,
    /// The host's own encoder choices; never negotiated with the receiver.
    #[serde(skip_serializing_if = "EncoderTuning::is_default")]
    pub tuning: EncoderTuning,
}
/// Host-only encoder tuning from the `hosting.*` settings. Every field is off by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EncoderTuning {
    /// Percent the one-frame rate-control buffer may grow when the frame cap is on.
    pub vbv_allowance: u32,
    /// Re-send the last frame on a still screen, keeping at least half the stream rate.
    pub min_frame_rate: bool,
    pub nvenc_spatial_aq: bool,
    /// NVENC two-pass encoding with a quarter-resolution first pass.
    pub nvenc_multipass: bool,
    /// `hosting.nvenc_backend = direct`: the direct NVENC encoder for CUDA frames.
    pub nvenc_direct: bool,
    /// `hosting.nvenc_split_frame = off`: never split a frame across encoder engines.
    pub nvenc_split_off: bool,
    /// Not a setting: the receiver listed `ref-invalidate-v1`, so the direct NVENC encoder
    /// keeps older reference frames to repair loss without a keyframe.
    pub ref_invalidation: bool,
    /// Not a setting: the receiver also listed `intra-refresh-v1`, so the direct NVENC
    /// encoder answers a loss report with a rolling intra refresh.
    pub intra_refresh: bool,
    /// Not a setting: slices per frame (AV1 tiles) a software-decoding receiver asked for, so
    /// it can decode on several cores. 0 keeps the encoder's own single slice.
    pub slices: u32,
}
impl EncoderTuning {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}
impl Default for VideoConfig {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            fps: 60,
            fps_millis: None,
            bitrate_kbps: 12000,
            encoder: Encoder::Auto,
            codec: VideoCodec::H264,
            container: VideoContainer::MpegTs,
            hdr: false,
            ten_bit: false,
            full_range: false,
            chroma_444: false,
            idr_on_request: false,
            frame_cap: false,
            tuning: EncoderTuning::default(),
        }
    }
}
impl VideoConfig {
    /// The stream rate as numerator and denominator: `fps`/1, or the fractional rate when
    /// `fps_millis` rounds up to `fps`. The NTSC rates (59.94, 119.88) become N*1000/1001.
    pub fn frame_rate(&self) -> (u32, u32) {
        match self.fps_millis {
            Some(millis)
                if self.fps <= 240 && millis.div_ceil(1000) == self.fps && millis % 1000 != 0 =>
            {
                if millis == (self.fps * 1_000_000 + 500) / 1001 {
                    (self.fps * 1000, 1001)
                } else {
                    (millis, 1000)
                }
            }
            _ => (self.fps, 1),
        }
    }
    /// Ten-bit pixels: HDR, or ten-bit SDR.
    pub fn is_ten_bit(&self) -> bool {
        self.hdr || self.ten_bit
    }
    /// The capture caps colorimetry: BT.2100 PQ for HDR, else BT.709 limited (or full) range.
    pub fn colorimetry(&self) -> &'static str {
        match (self.hdr, self.full_range) {
            (true, _) => "bt2100-pq",
            (false, false) => "2:3:5:1",
            (false, true) => "1:3:5:1",
        }
    }
    pub fn validate(&self) -> Result<()> {
        if self.ten_bit && !self.hdr && self.codec == VideoCodec::H264 {
            bail!("ten-bit SDR requires HEVC Main 10 or 10-bit AV1");
        }
        if self.hdr && self.codec == VideoCodec::H264 {
            bail!("HDR streaming requires HEVC Main 10 or 10-bit AV1");
        }
        if self.chroma_444 && self.is_ten_bit() {
            bail!("4:4:4 chroma is eight-bit only");
        }
        let av1_container = matches!(self.container, VideoContainer::Ivf | VideoContainer::Obu);
        if av1_container != (self.codec == VideoCodec::Av1) {
            bail!("AV1 requires IVF or OBU; H264/HEVC require MPEG-TS or Annex-B");
        }
        if self.width < 16
            || self.height < 16
            || self.width > 8192
            || self.height > 8192
            || !self.width.is_multiple_of(2)
            || !self.height.is_multiple_of(2)
        {
            bail!("video dimensions must be even and between 16 and 8192");
        }
        if self.fps == 0 || self.fps > 240 {
            bail!("fps must be 1..240");
        }
        if self.bitrate_kbps < 100 || self.bitrate_kbps > 360000 {
            bail!("bitrate must be 100..360000 kbps");
        }
        Ok(())
    }
}
mod owned_target;
pub use owned_target::*;
mod audio;
mod bitstream;
pub use bitstream::{BitstreamFramer, audio_bitstream_plan};
pub mod cursor;
mod gamescope;
mod gamescope_ready;
pub use gamescope_ready::{
    GameReadyState, OutputModeAckError, OutputModeRefusal, PendingOutputMode, ReadyEvents,
    supported as ready_events_supported,
};
pub mod priority;
mod process;
mod video;
use audio::validate_sink_name;
pub use audio::*;
pub use gamescope::*;
pub use process::*;
pub use video::*;

/// An optional guardian-owned directory for all persistent session resources.
fn resource_root() -> Result<Option<PathBuf>> {
    let Some(path) = std::env::var_os("MYGS_RESOURCE_ROOT") else {
        return Ok(None);
    };
    let root = PathBuf::from(path);
    if !root.is_absolute() {
        bail!("MYGS_RESOURCE_ROOT must be absolute");
    }
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let meta = std::fs::symlink_metadata(&root)?;
    if !meta.is_dir()
        || meta.uid() != unsafe { libc::getuid() }
        || meta.permissions().mode() & 0o077 != 0
    {
        bail!("MYGS_RESOURCE_ROOT must be an owned private directory");
    }
    Ok(Some(root))
}

mod ivf;
pub use ivf::*;
mod hdr_metadata;
pub use hdr_metadata::HdrMetadata;

#[cfg(test)]
#[test]
fn frame_rate_keeps_the_fraction_only_when_it_rounds_up_to_fps() {
    let rate = |fps, fps_millis| {
        VideoConfig {
            fps,
            fps_millis,
            ..Default::default()
        }
        .frame_rate()
    };
    assert_eq!(rate(60, None), (60, 1));
    assert_eq!(rate(60, Some(59_940)), (60_000, 1001));
    assert_eq!(rate(120, Some(119_880)), (120_000, 1001));
    assert_eq!(rate(60, Some(59_900)), (59_900, 1000));
    assert_eq!(rate(60, Some(60_000)), (60, 1));
    // A stale fraction from another rate is ignored.
    assert_eq!(rate(30, Some(59_940)), (30, 1));
    assert_eq!(rate(60, Some(58_500)), (60, 1));
}
