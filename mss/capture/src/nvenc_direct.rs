//! Direct NVENC encoder (`hosting.nvenc_backend = direct`): the NVIDIA Video Codec SDK
//! encode API called without GStreamer's nvcodec element, fed by Streamscope's CUDA frames. It is the base for split-frame encoding (build
//! list row 69), reference frame invalidation and intra refresh.
//!
//! `libnvidia-encode.so.1` (part of the NVIDIA driver) is loaded at run time. The FFI below
//! is hand-written from the SDK's documented interface, API version 12.1, and declares only
//! what this encoder uses: the fields it sets sit at their SDK offsets, every tail is
//! zeroed reserved space at least as large as the SDK's. No SDK or GPL code is copied.
//!
//! H.264 and HEVC (8-bit, Main 10, HDR) only; AV1 and system-memory frames stay on the
//! GStreamer encoder.
use crate::encoders::frame_share;
use crate::{BitrateControl, KeyframeRequester};
use anyhow::{Context, Result, anyhow, bail, ensure};
use gst::glib::translate::ToGlibPtr;
use gst::prelude::*;
use mss_media::{Encoder, VideoCodec, VideoConfig};
use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, c_int, c_void};
use std::mem::zeroed;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

const LIBRARY: &CStr = c"libnvidia-encode.so.1";
const API_MAJOR: u32 = 12;
const API_MINOR: u32 = 1;
const API_VERSION: u32 = API_MAJOR | (API_MINOR << 24);
/// The SDK's struct version word; `high` is the top bit some structs carry.
const fn struct_version(version: u32, high: bool) -> u32 {
    API_VERSION | (version << 16) | (0x7 << 28) | if high { 1 << 31 } else { 0 }
}
const FUNCTION_LIST_VER: u32 = struct_version(2, false);
const OPEN_SESSION_VER: u32 = struct_version(1, false);
const CAPS_PARAM_VER: u32 = struct_version(1, false);
const CONFIG_VER: u32 = struct_version(8, true);
const PRESET_CONFIG_VER: u32 = struct_version(4, true);
const INIT_PARAMS_VER: u32 = struct_version(6, true);
const RECONFIGURE_VER: u32 = struct_version(1, true);
const REGISTER_RESOURCE_VER: u32 = struct_version(4, false);
const MAP_INPUT_RESOURCE_VER: u32 = struct_version(4, false);
const CREATE_BITSTREAM_VER: u32 = struct_version(1, false);
const PIC_PARAMS_VER: u32 = struct_version(6, true);
const LOCK_BITSTREAM_VER: u32 = struct_version(2, false);

const DEVICE_TYPE_CUDA: u32 = 1;
const RESOURCE_TYPE_CUDA_DEVICE_PTR: u32 = 1;
const BUFFER_FORMAT_NV12: u32 = 0x1;
const BUFFER_FORMAT_YUV420_10BIT: u32 = 0x0001_0000;
const TUNING_ULTRA_LOW_LATENCY: u32 = 3;
const RC_CBR: u32 = 0x2;
const RC_FLAG_ENABLE_AQ: u32 = 1 << 3;
const MULTI_PASS_QUARTER: u32 = 1;
const INFINITE_GOP: u32 = 0xffff_ffff;
const PIC_STRUCT_FRAME: u32 = 1;
const PIC_FLAG_FORCE_IDR: u32 = 0x2;
const PIC_FLAG_OUTPUT_SPSPPS: u32 = 0x4;
const PIC_TYPE_IDR: u32 = 3;
const CAPS_NUM_ENCODER_ENGINES: u32 = 49;
const CAPS_SUPPORT_INTRA_REFRESH: u32 = 25;
/// `splitEncodeMode` of the initialize flags: the driver picks the strip count, or off.
const SPLIT_AUTO_FORCED: u32 = 1;
const SPLIT_DISABLED: u32 = 15;
const INIT_FLAG_SPLIT_SHIFT: u32 = 5;
/// Word indexes into `Config::codec` (the SDK's codec config union).
const H264_FLAGS: usize = 0;
const H264_REPEAT_SPSPPS: u32 = 1 << 12;
const H264_IDR_PERIOD: usize = 2;
const H264_MAX_REF_FRAMES: usize = 15;
const H264_INTRA_REFRESH: u32 = 1 << 10;
/// `intraRefreshPeriod`; `intraRefreshCnt` is the next word.
const H264_INTRA_REFRESH_PERIOD: usize = 13;
const H264_VUI: usize = 18;
const HEVC_FLAGS: usize = 4;
const HEVC_REPEAT_SPSPPS: u32 = 1 << 7;
const HEVC_BIT_DEPTH_MINUS8_SHIFT: u32 = 11;
const HEVC_IDR_PERIOD: usize = 5;
const HEVC_MAX_REF_FRAMES: usize = 8;
const HEVC_INTRA_REFRESH: u32 = 1 << 8;
const HEVC_INTRA_REFRESH_PERIOD: usize = 6;
/// Word index of `forceIntraRefreshWithFrameCnt` in `PicParams::codec`.
const H264_FORCE_INTRA_REFRESH: usize = 4;
const HEVC_FORCE_INTRA_REFRESH: usize = 3;
/// VUI word (from `H264_VUI` or `HEVC_VUI`): the stream says it never reorders pictures.
const VUI_BITSTREAM_RESTRICTION: usize = 12;
/// Reference frames kept for invalidation; fits H.264 and HEVC at 4K.
const REF_FRAMES: usize = 5;
const HEVC_VUI: usize = 16;
/// The registrations kept per session; frames come from a small recycled pool.
const MAX_REGISTERED: usize = 32;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Guid(u32, u16, u16, [u8; 8]);
const CODEC_H264: Guid = Guid(
    0x6bc82762,
    0x4e63,
    0x4ca4,
    [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf],
);
const CODEC_HEVC: Guid = Guid(
    0x790cdc88,
    0x4522,
    0x4d7b,
    [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03],
);
const PRESET_P1: Guid = Guid(
    0xfc0a8d3e,
    0x45f8,
    0x4cf8,
    [0x80, 0xc7, 0x29, 0x88, 0x71, 0x59, 0x0e, 0xbf],
);
const PROFILE_HEVC_MAIN10: Guid = Guid(
    0xfa4d2b6c,
    0x3a5b,
    0x411a,
    [0x80, 0x18, 0x0a, 0x3f, 0x5e, 0x3c, 0x9b, 0xe5],
);

#[repr(C)]
struct FunctionList {
    version: u32,
    reserved: u32,
    /// The SDK has 318 slots; the rest is slack for a newer driver.
    functions: [*mut c_void; 510],
}
#[repr(C)]
struct OpenSessionParams {
    version: u32,
    device_type: u32,
    device: *mut c_void,
    reserved: *mut c_void,
    api_version: u32,
    reserved1: [u32; 253],
    reserved2: [*mut c_void; 64],
}
#[repr(C)]
struct CapsParam {
    version: u32,
    caps_to_query: u32,
    reserved: [u32; 62],
}
#[repr(C)]
#[derive(Clone, Copy)]
struct RcParams {
    version: u32,
    rate_control_mode: u32,
    const_qp: [u32; 3],
    average_bit_rate: u32,
    max_bit_rate: u32,
    vbv_buffer_size: u32,
    vbv_initial_delay: u32,
    flags: u32,
    qp: [u32; 9],
    temporal_layer_idx_mask: u32,
    temporal_layer_qp: [u8; 8],
    quality_and_offsets: [u8; 8],
    qp_map_mode: u32,
    multi_pass: u32,
    reserved: [u32; 6],
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Config {
    version: u32,
    profile: Guid,
    gop_length: u32,
    frame_interval_p: i32,
    mono_chrome: u32,
    frame_field_mode: u32,
    mv_precision: u32,
    rc: RcParams,
    codec: [u32; 448],
    reserved: [u32; 278],
    reserved2: [*mut c_void; 64],
}
#[repr(C)]
struct PresetConfig {
    version: u32,
    reserved: u32,
    config: Config,
    tail: [u64; 512],
}
#[repr(C)]
#[derive(Clone, Copy)]
struct InitParams {
    version: u32,
    encode_guid: Guid,
    preset_guid: Guid,
    width: u32,
    height: u32,
    dar_width: u32,
    dar_height: u32,
    rate_num: u32,
    rate_den: u32,
    enable_async: u32,
    enable_ptd: u32,
    flags: u32,
    priv_data_size: u32,
    priv_data: *mut c_void,
    config: *mut Config,
    max_width: u32,
    max_height: u32,
    me_hints: [u32; 8],
    tuning: u32,
    buffer_format: u32,
    reserved: [u32; 287],
    reserved2: [*mut c_void; 64],
}
#[repr(C)]
struct ReconfigureParams {
    version: u32,
    reserved: u32,
    init: InitParams,
    /// Reset and force-IDR flags, left zero: a new bitrate needs neither.
    tail: [u32; 64],
}
#[repr(C)]
struct RegisterResource {
    version: u32,
    resource_type: u32,
    width: u32,
    height: u32,
    pitch: u32,
    sub_resource_index: u32,
    resource: *mut c_void,
    registered: *mut c_void,
    buffer_format: u32,
    buffer_usage: u32,
    tail: [u64; 256],
}
#[repr(C)]
struct MapInputResource {
    version: u32,
    sub_resource_index: u32,
    input_resource: *mut c_void,
    registered: *mut c_void,
    mapped: *mut c_void,
    mapped_format: u32,
    tail: [u32; 511],
}
#[repr(C)]
struct CreateBitstreamBuffer {
    version: u32,
    size: u32,
    memory_heap: u32,
    reserved: u32,
    bitstream: *mut c_void,
    bitstream_ptr: *mut c_void,
    tail: [u64; 128],
}
#[repr(C)]
struct PicParams {
    version: u32,
    input_width: u32,
    input_height: u32,
    input_pitch: u32,
    flags: u32,
    frame_idx: u32,
    timestamp: u64,
    duration: u64,
    input: *mut c_void,
    output: *mut c_void,
    completion_event: *mut c_void,
    buffer_format: u32,
    picture_struct: u32,
    picture_type: u32,
    reserved: u32,
    /// The SDK's codec picture params union (8-byte aligned, it holds pointers).
    codec: [u32; 256],
    tail: [u64; 896],
}
#[repr(C)]
struct LockBitstream {
    version: u32,
    flags: u32,
    output: *mut c_void,
    slice_offsets: *mut u32,
    frame_idx: u32,
    hw_status: u32,
    num_slices: u32,
    size: u32,
    timestamp: u64,
    duration: u64,
    data: *mut c_void,
    picture_type: u32,
    tail: [u32; 1023],
}

type Session = *mut c_void;
/// The entries of the SDK function list this encoder calls, by their slot.
struct Api {
    caps: unsafe extern "C" fn(Session, Guid, *mut CapsParam, *mut c_int) -> u32,
    initialize: unsafe extern "C" fn(Session, *mut InitParams) -> u32,
    create_bitstream: unsafe extern "C" fn(Session, *mut CreateBitstreamBuffer) -> u32,
    destroy_bitstream: unsafe extern "C" fn(Session, *mut c_void) -> u32,
    encode: unsafe extern "C" fn(Session, *mut PicParams) -> u32,
    lock: unsafe extern "C" fn(Session, *mut LockBitstream) -> u32,
    unlock: unsafe extern "C" fn(Session, *mut c_void) -> u32,
    map: unsafe extern "C" fn(Session, *mut MapInputResource) -> u32,
    unmap: unsafe extern "C" fn(Session, *mut c_void) -> u32,
    destroy: unsafe extern "C" fn(Session) -> u32,
    invalidate: unsafe extern "C" fn(Session, u64) -> u32,
    open: unsafe extern "C" fn(*mut OpenSessionParams, *mut Session) -> u32,
    register: unsafe extern "C" fn(Session, *mut RegisterResource) -> u32,
    unregister: unsafe extern "C" fn(Session, *mut c_void) -> u32,
    reconfigure: unsafe extern "C" fn(Session, *mut ReconfigureParams) -> u32,
    preset_config: unsafe extern "C" fn(Session, Guid, Guid, u32, *mut PresetConfig) -> u32,
}

/// A non-null driver symbol as the function pointer type `T`.
unsafe fn function<T>(pointer: *mut c_void) -> T {
    unsafe { std::mem::transmute_copy::<*mut c_void, T>(&pointer) }
}

fn load(library: &CStr) -> Result<Api> {
    let name = library.to_string_lossy();
    // Never closed: the driver library stays for the life of the process.
    let handle = unsafe { libc::dlopen(library.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    ensure!(!handle.is_null(), "{name} is not installed");
    let symbol = |symbol: &CStr| {
        let found = unsafe { libc::dlsym(handle, symbol.as_ptr()) };
        ensure!(
            !found.is_null(),
            "{name} lacks {}",
            symbol.to_string_lossy()
        );
        Ok(found)
    };
    let max_version: unsafe extern "C" fn(*mut u32) -> u32 =
        unsafe { function(symbol(c"NvEncodeAPIGetMaxSupportedVersion")?) };
    let create: unsafe extern "C" fn(*mut FunctionList) -> u32 =
        unsafe { function(symbol(c"NvEncodeAPICreateInstance")?) };
    let mut supported = 0u32;
    check(unsafe { max_version(&mut supported) }, "version query")?;
    ensure!(
        supported >= (API_MAJOR << 4 | API_MINOR),
        "the NVIDIA driver's encode API {}.{} is older than {API_MAJOR}.{API_MINOR}",
        supported >> 4,
        supported & 0xf
    );
    let mut list: Box<FunctionList> = Box::new(unsafe { zeroed() });
    list.version = FUNCTION_LIST_VER;
    check(unsafe { create(&mut *list) }, "function list")?;
    macro_rules! slot {
        ($index:expr) => {{
            ensure!(
                !list.functions[$index].is_null(),
                "{name} lacks encode function {}",
                $index
            );
            unsafe { function(list.functions[$index]) }
        }};
    }
    Ok(Api {
        caps: slot!(7),
        initialize: slot!(11),
        create_bitstream: slot!(14),
        destroy_bitstream: slot!(15),
        encode: slot!(16),
        lock: slot!(17),
        unlock: slot!(18),
        map: slot!(25),
        unmap: slot!(26),
        destroy: slot!(27),
        invalidate: slot!(28),
        open: slot!(29),
        register: slot!(30),
        unregister: slot!(31),
        reconfigure: slot!(32),
        preset_config: slot!(39),
    })
}

fn api() -> Result<&'static Api> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| load(LIBRARY).map_err(|error| format!("{error:#}")))
        .as_ref()
        .map_err(|error| anyhow!("{error}"))
}

fn check(status: u32, what: &str) -> Result<()> {
    let name = match status {
        0 => return Ok(()),
        1 => "no encode device",
        2 => "unsupported device",
        4 => "device does not exist",
        8 => "invalid parameter",
        10 => "out of memory",
        12 => "unsupported parameter",
        15 => "invalid version",
        20 => "generic error",
        21 => "incompatible client key",
        _ => "error",
    };
    bail!("NVENC {what}: {name} ({status})")
}

/// Whether this stream is one the direct backend takes: the owner chose it, NVENC is the
/// encoder, the frames are already CUDA memory and the codec is H.264 or HEVC.
pub(crate) fn wanted(video: &VideoConfig, backend: &Encoder, cuda_frames: bool) -> bool {
    // 4:4:4 and slices are set on the GStreamer element only.
    video.tuning.nvenc_direct
        && !video.chroma_444
        && video.tuning.slices == 0
        && cuda_frames
        && matches!(backend, Encoder::Nvenc)
        && matches!(video.codec, VideoCodec::H264 | VideoCodec::Hevc)
}

/// The direct encoder when it is wanted and opens; any failure is one log line and the
/// GStreamer encoder (None).
pub(crate) fn select<T>(wanted: bool, open: impl FnOnce() -> Result<T>) -> Option<T> {
    if !wanted {
        return None;
    }
    open()
        .inspect_err(|error| {
            eprintln!("MyGS direct NVENC unavailable, using the GStreamer encoder: {error:#}")
        })
        .ok()
}

/// Split-frame encoding: only HEVC, on a GPU with more than one encoder engine,
/// at 4K and 90 FPS or more, unless `hosting.nvenc_split_frame` is Off.
fn split_mode(video: &VideoConfig, engines: i32) -> u32 {
    if video.codec != VideoCodec::Hevc {
        return 0; // H.264 has no split encode; the field stays at its default.
    }
    let high_rate_4k =
        u64::from(video.width) * u64::from(video.height) >= 3840 * 2160 && video.fps >= 90;
    if engines > 1 && high_rate_4k && !video.tuning.nvenc_split_off {
        SPLIT_AUTO_FORCED
    } else {
        SPLIT_DISABLED
    }
}

fn buffer_format(video: &VideoConfig) -> u32 {
    if video.is_ten_bit() {
        BUFFER_FORMAT_YUV420_10BIT
    } else {
        BUFFER_FORMAT_NV12
    }
}

fn set_rate(rc: &mut RcParams, video: &VideoConfig, kbps: u32) {
    rc.rate_control_mode = RC_CBR;
    rc.average_bit_rate = kbps.saturating_mul(1000);
    rc.max_bit_rate = rc.average_bit_rate;
    if let (true, Some(kbits)) = (
        video.frame_cap,
        frame_share(kbps, video.fps, video.tuning.vbv_allowance),
    ) {
        rc.vbv_buffer_size = kbits.saturating_mul(1000);
        rc.vbv_initial_delay = rc.vbv_buffer_size;
    }
}

/// The stream's settings on top of the driver's P1 ultra-low-latency preset: the same
/// choices the GStreamer NVENC element gets in `encoders::native_encoder`.
fn apply_config(config: &mut Config, video: &VideoConfig) {
    config.version = CONFIG_VER;
    config.gop_length = if video.idr_on_request {
        INFINITE_GOP
    } else {
        video.fps
    };
    config.frame_interval_p = 1;
    set_rate(&mut config.rc, video, video.bitrate_kbps);
    if video.tuning.nvenc_spatial_aq {
        config.rc.flags |= RC_FLAG_ENABLE_AQ;
    }
    if video.tuning.nvenc_multipass {
        config.rc.multi_pass = MULTI_PASS_QUARTER;
    }
    let vui = if video.codec == VideoCodec::Hevc {
        config.codec[HEVC_FLAGS] |= HEVC_REPEAT_SPSPPS;
        config.codec[HEVC_IDR_PERIOD] = config.gop_length;
        if video.is_ten_bit() {
            config.profile = PROFILE_HEVC_MAIN10;
            config.codec[HEVC_FLAGS] = config.codec[HEVC_FLAGS]
                & !(7 << HEVC_BIT_DEPTH_MINUS8_SHIFT)
                | 2 << HEVC_BIT_DEPTH_MINUS8_SHIFT;
        }
        HEVC_VUI
    } else {
        config.codec[H264_FLAGS] |= H264_REPEAT_SPSPPS;
        config.codec[H264_IDR_PERIOD] = config.gop_length;
        H264_VUI
    };
    if video.tuning.ref_invalidation {
        // Older references stay for invalidation; the restriction flag keeps decoders from
        // holding output back for the larger reference set.
        let max_refs = if video.codec == VideoCodec::Hevc {
            HEVC_MAX_REF_FRAMES
        } else {
            H264_MAX_REF_FRAMES
        };
        config.codec[max_refs] = REF_FRAMES as u32;
        config.codec[vui + VUI_BITSTREAM_RESTRICTION] = 1;
    }
    if video.tuning.intra_refresh {
        // A wave runs only when a loss report forces one, plus one a minute; NVENC needs the
        // infinite GOP the receiver's recovery requests already give.
        let (flags, flag, period) = if video.codec == VideoCodec::Hevc {
            (HEVC_FLAGS, HEVC_INTRA_REFRESH, HEVC_INTRA_REFRESH_PERIOD)
        } else {
            (H264_FLAGS, H264_INTRA_REFRESH, H264_INTRA_REFRESH_PERIOD)
        };
        config.codec[flags] |= flag;
        config.codec[period] = video.fps.saturating_mul(60);
        config.codec[period + 1] = refresh_frames(video);
    }
    // VUI words: [2] signal type present, [3] format (5 unspecified), [4] full range,
    // [5] colour description present, [6] primaries, [7] transfer, [8] matrix.
    let (primaries, transfer, matrix) = if video.hdr { (9, 16, 9) } else { (1, 1, 1) };
    config.codec[vui + 2..vui + 9].copy_from_slice(&[
        1,
        5,
        u32::from(video.full_range && !video.hdr),
        1,
        primaries,
        transfer,
        matrix,
    ]);
}

/// Frames one intra refresh wave spreads over: a quarter second.
fn refresh_frames(video: &VideoConfig) -> u32 {
    (video.fps / 4).max(2)
}

/// Starts an intra refresh wave on this picture.
fn force_refresh(picture: &mut PicParams, video: &VideoConfig) {
    let word = if video.codec == VideoCodec::Hevc {
        HEVC_FORCE_INTRA_REFRESH
    } else {
        H264_FORCE_INTRA_REFRESH
    };
    picture.codec[word] = refresh_frames(video);
}

fn init_params(video: &VideoConfig, engines: i32, config: *mut Config) -> InitParams {
    let (rate_num, rate_den) = video.frame_rate();
    InitParams {
        version: INIT_PARAMS_VER,
        encode_guid: if video.codec == VideoCodec::Hevc {
            CODEC_HEVC
        } else {
            CODEC_H264
        },
        preset_guid: PRESET_P1,
        width: video.width,
        height: video.height,
        dar_width: video.width,
        dar_height: video.height,
        rate_num,
        rate_den,
        enable_ptd: 1,
        flags: split_mode(video, engines) << INIT_FLAG_SPLIT_SHIFT,
        config,
        tuning: TUNING_ULTRA_LOW_LATENCY,
        buffer_format: buffer_format(video),
        ..unsafe { zeroed() }
    }
}

const GST_MAP_CUDA: u32 = (1 << 16) << 1;
unsafe extern "C" {
    fn gst_cuda_context_get_handle(context: *mut gst::ffi::GstObject) -> *mut c_void;
    fn gst_cuda_context_push(context: *mut gst::ffi::GstObject) -> gst::glib::ffi::gboolean;
    fn gst_cuda_context_pop(old: *mut *mut c_void) -> gst::glib::ffi::gboolean;
}

/// Live requests from other threads, applied by the encode thread on its next frame.
struct Controls {
    /// A new target in kbps; zero when none is waiting.
    pending_kbps: AtomicU32,
    idr: AtomicBool,
    /// The receiver lost every frame after this PTS; `NO_LOSS` when none is waiting.
    lost_after: AtomicU64,
}
const NO_LOSS: u64 = u64::MAX;
impl Default for Controls {
    fn default() -> Self {
        Self {
            pending_kbps: AtomicU32::new(0),
            idr: AtomicBool::new(false),
            lost_after: AtomicU64::new(NO_LOSS),
        }
    }
}

/// What a loss report does to the next frame, given the frames the encoder holds (oldest
/// first): their PTS and whether each is still a valid reference.
#[derive(Debug, PartialEq, Eq)]
enum Repair {
    /// Invalidate these references; the next frame is a recovery point.
    Invalidate(Vec<u64>),
    /// No reference at or before the loss is left (or none was kept): only an IDR repairs.
    Idr,
}
fn plan_repair(references: &VecDeque<(u64, bool)>, lost_after: u64) -> Repair {
    // The receiver's last decoded frame is itself held exactly when the oldest one is older.
    if references
        .front()
        .is_none_or(|(oldest, _)| *oldest > lost_after)
    {
        return Repair::Idr;
    }
    Repair::Invalidate(
        references
            .iter()
            .filter(|(pts, valid)| *valid && *pts > lost_after)
            .map(|(pts, _)| *pts)
            .collect(),
    )
}

fn requester(controls: Arc<Controls>) -> KeyframeRequester {
    let lost = controls.clone();
    KeyframeRequester::new(move || {
        controls.idr.store(true, Ordering::Relaxed);
        Ok(())
    })
    .with_lost_after(move |after| {
        // Several reports before the next frame: the earliest loss covers them all.
        lost.lost_after.fetch_min(after, Ordering::Relaxed);
        Ok(())
    })
}

pub(crate) struct Encoded {
    pub pts_ns: u64,
    pub keyframe: bool,
    /// See `CapturePacket::recovery_after`.
    pub recovery_after: Option<u64>,
    pub data: Vec<u8>,
}

pub(crate) struct DirectEncoder {
    api: &'static Api,
    /// The frames' GstCudaContext.
    context: gst::Object,
    session: Session,
    bitstream: *mut c_void,
    config: Box<Config>,
    init: InitParams,
    video: VideoConfig,
    /// NVENC registrations by frame device pointer and pitch.
    registered: HashMap<(u64, u32), *mut c_void>,
    controls: Arc<Controls>,
    target_kbps: Arc<AtomicU32>,
    engines: i32,
    /// The last `REF_FRAMES` frames since the last IDR, oldest first: PTS and whether it is
    /// still a valid reference. Empty unless the receiver asked for reference invalidation.
    references: VecDeque<(u64, bool)>,
    /// A loss report's recovery point starts an intra refresh wave on the next frame.
    refresh: bool,
}
unsafe impl Send for DirectEncoder {}

impl DirectEncoder {
    /// Opens an encode session on the CUDA context `context` carries (the pipeline's).
    pub fn open(video: &VideoConfig, context: &gst::Context) -> Result<Self> {
        let api = api()?;
        let cuda = context
            .structure()
            .get::<gst::Object>("gst.cuda.context")
            .map_err(|_| anyhow!("the pipeline has no CUDA context"))?;
        let mut encoder = Self {
            api,
            context: cuda,
            session: std::ptr::null_mut(),
            bitstream: std::ptr::null_mut(),
            config: Box::new(unsafe { zeroed() }),
            init: unsafe { zeroed() },
            video: video.clone(),
            registered: HashMap::new(),
            controls: Arc::default(),
            target_kbps: Arc::new(AtomicU32::new(video.bitrate_kbps)),
            engines: 1,
            references: VecDeque::new(),
            refresh: false,
        };
        encoder.with_context(|encoder| encoder.start())?;
        Ok(encoder)
    }

    fn with_context<T>(&mut self, work: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        ensure!(
            unsafe { gst_cuda_context_push(self.context.as_ptr()) } != 0,
            "CUDA context unavailable"
        );
        let result = work(self);
        unsafe { gst_cuda_context_pop(std::ptr::null_mut()) };
        result
    }

    fn start(&mut self) -> Result<()> {
        let api = self.api;
        let mut open: OpenSessionParams = unsafe { zeroed() };
        open.version = OPEN_SESSION_VER;
        open.device_type = DEVICE_TYPE_CUDA;
        open.device = unsafe { gst_cuda_context_get_handle(self.context.as_ptr()) };
        open.api_version = API_VERSION;
        // A failed open still returns a session that must be destroyed (Drop does).
        check(
            unsafe { (api.open)(&mut open, &mut self.session) },
            "open session",
        )?;
        let codec = if self.video.codec == VideoCodec::Hevc {
            CODEC_HEVC
        } else {
            CODEC_H264
        };
        let mut caps: CapsParam = unsafe { zeroed() };
        caps.version = CAPS_PARAM_VER;
        caps.caps_to_query = CAPS_NUM_ENCODER_ENGINES;
        let mut engines: c_int = 0;
        if unsafe { (api.caps)(self.session, codec, &mut caps, &mut engines) } == 0 {
            self.engines = engines.max(1);
        }
        if self.video.tuning.intra_refresh {
            caps.caps_to_query = CAPS_SUPPORT_INTRA_REFRESH;
            let mut supported: c_int = 0;
            let status = unsafe { (api.caps)(self.session, codec, &mut caps, &mut supported) };
            if status != 0 || supported == 0 {
                // A loss is then repaired as without intra refresh.
                self.video.tuning.intra_refresh = false;
                eprintln!("MyGS direct NVENC: intra refresh unsupported");
            }
        }
        let mut preset: Box<PresetConfig> = Box::new(unsafe { zeroed() });
        preset.version = PRESET_CONFIG_VER;
        preset.config.version = CONFIG_VER;
        check(
            unsafe {
                (api.preset_config)(
                    self.session,
                    codec,
                    PRESET_P1,
                    TUNING_ULTRA_LOW_LATENCY,
                    &mut *preset,
                )
            },
            "preset",
        )?;
        *self.config = preset.config;
        apply_config(&mut self.config, &self.video);
        self.init = init_params(&self.video, self.engines, &mut *self.config);
        check(
            unsafe { (api.initialize)(self.session, &mut self.init) },
            "initialize",
        )?;
        let mut bitstream: CreateBitstreamBuffer = unsafe { zeroed() };
        bitstream.version = CREATE_BITSTREAM_VER;
        check(
            unsafe { (api.create_bitstream)(self.session, &mut bitstream) },
            "bitstream buffer",
        )?;
        self.bitstream = bitstream.bitstream;
        Ok(())
    }

    /// Encoder engines the GPU reports and whether this session splits frames across them.
    pub fn split_frame(&self) -> (i32, bool) {
        (
            self.engines,
            split_mode(&self.video, self.engines) == SPLIT_AUTO_FORCED,
        )
    }

    pub fn bitrate_control(&self) -> BitrateControl {
        let controls = self.controls.clone();
        let target = self.target_kbps.clone();
        BitrateControl {
            max_kbps: 360_000,
            target_kbps: target.clone(),
            apply: Arc::new(move |kbps| {
                target.store(kbps, Ordering::Relaxed);
                controls.pending_kbps.store(kbps, Ordering::Relaxed);
                Ok(())
            }),
        }
    }

    pub fn keyframe_requester(&self) -> KeyframeRequester {
        requester(self.controls.clone())
    }

    fn reconfigure(&mut self, kbps: u32) -> Result<()> {
        let previous = self.config.rc;
        set_rate(&mut self.config.rc, &self.video, kbps);
        let mut params: Box<ReconfigureParams> = Box::new(unsafe { zeroed() });
        params.version = RECONFIGURE_VER;
        params.init = self.init;
        let result = check(
            unsafe { (self.api.reconfigure)(self.session, &mut *params) },
            "bitrate change",
        );
        if result.is_err() {
            self.config.rc = previous;
        }
        result
    }

    /// Encodes one CUDA frame; the access unit keeps the frame's own PTS.
    pub fn encode(&mut self, sample: &gst::Sample) -> Result<Encoded> {
        let buffer = sample.buffer().context("frame without buffer")?;
        let pts_ns = buffer.pts().context("frame PTS missing")?.nseconds();
        let info = gst_video::VideoInfo::from_caps(sample.caps().context("frame caps missing")?)?;
        let format = if self.video.is_ten_bit() {
            gst_video::VideoFormat::P01010le
        } else {
            gst_video::VideoFormat::Nv12
        };
        ensure!(
            info.format() == format
                && info.width() == self.video.width
                && info.height() == self.video.height,
            "frame does not match the encoder session"
        );
        let mut frame: gst_video::ffi::GstVideoFrame = unsafe { zeroed() };
        ensure!(
            unsafe {
                gst_video::ffi::gst_video_frame_map(
                    &mut frame,
                    info.to_glib_none().0 as *mut _,
                    buffer.as_mut_ptr(),
                    gst::ffi::GST_MAP_READ | GST_MAP_CUDA,
                )
            } != 0,
            "CUDA frame map unavailable"
        );
        let result = self.with_context(|encoder| {
            let pitch = u32::try_from(frame.info.stride[0])?;
            let luma = frame.data[0] as u64;
            // NVENC reads one device pointer: chroma must follow the luma rows directly.
            ensure!(
                frame.data[1] as u64 == luma + u64::from(pitch) * u64::from(encoder.video.height),
                "CUDA frame planes are not contiguous"
            );
            encoder.encode_mapped(luma, pitch, pts_ns)
        });
        unsafe { gst_video::ffi::gst_video_frame_unmap(&mut frame) };
        result
    }

    /// Applies a waiting loss report: the PTS the next frame recovers after, or an IDR
    /// request when invalidation cannot repair it.
    fn repair_loss(&mut self) -> Option<u64> {
        let lost_after = self.controls.lost_after.swap(NO_LOSS, Ordering::Relaxed);
        if lost_after == NO_LOSS {
            return None;
        }
        if let Repair::Invalidate(frames) = plan_repair(&self.references, lost_after) {
            let api = self.api;
            if frames
                .iter()
                .all(|pts| unsafe { (api.invalidate)(self.session, *pts) } == 0)
            {
                for (pts, valid) in &mut self.references {
                    *valid &= *pts <= lost_after;
                }
                // A wave's first frame is a P frame like any other: it is a recovery point
                // only because the lost references are gone first.
                self.refresh = self.video.tuning.intra_refresh;
                return Some(lost_after);
            }
        }
        self.controls.idr.store(true, Ordering::Relaxed);
        None
    }

    fn encode_mapped(&mut self, device_ptr: u64, pitch: u32, pts_ns: u64) -> Result<Encoded> {
        let api = self.api;
        let recovery_after = self.repair_loss();
        let kbps = self.controls.pending_kbps.swap(0, Ordering::Relaxed);
        if kbps != 0
            && let Err(error) = self.reconfigure(kbps)
        {
            // The stream keeps its bitrate instead of ending.
            self.target_kbps
                .store(self.config.rc.average_bit_rate / 1000, Ordering::Relaxed);
            eprintln!("MyGS direct NVENC: {error:#}");
        }
        let registered = match self.registered.get(&(device_ptr, pitch)) {
            Some(registered) => *registered,
            None => {
                if self.registered.len() >= MAX_REGISTERED {
                    self.unregister_all();
                }
                let mut register: Box<RegisterResource> = Box::new(unsafe { zeroed() });
                register.version = REGISTER_RESOURCE_VER;
                register.resource_type = RESOURCE_TYPE_CUDA_DEVICE_PTR;
                register.width = self.video.width;
                register.height = self.video.height;
                register.pitch = pitch;
                register.resource = device_ptr as *mut c_void;
                register.buffer_format = buffer_format(&self.video);
                check(
                    unsafe { (api.register)(self.session, &mut *register) },
                    "register frame",
                )?;
                self.registered
                    .insert((device_ptr, pitch), register.registered);
                register.registered
            }
        };
        let mut map: Box<MapInputResource> = Box::new(unsafe { zeroed() });
        map.version = MAP_INPUT_RESOURCE_VER;
        map.registered = registered;
        check(unsafe { (api.map)(self.session, &mut *map) }, "map frame")?;
        let result = (|| {
            let mut picture: Box<PicParams> = Box::new(unsafe { zeroed() });
            picture.version = PIC_PARAMS_VER;
            picture.input_width = self.video.width;
            picture.input_height = self.video.height;
            picture.input_pitch = pitch;
            if self.controls.idr.swap(false, Ordering::Relaxed) {
                picture.flags = PIC_FLAG_FORCE_IDR | PIC_FLAG_OUTPUT_SPSPPS;
            } else if std::mem::take(&mut self.refresh) {
                force_refresh(&mut picture, &self.video);
            }
            picture.timestamp = pts_ns;
            picture.input = map.mapped;
            picture.output = self.bitstream;
            picture.buffer_format = map.mapped_format;
            picture.picture_struct = PIC_STRUCT_FRAME;
            check(
                unsafe { (api.encode)(self.session, &mut *picture) },
                "encode",
            )?;
            let mut lock: Box<LockBitstream> = Box::new(unsafe { zeroed() });
            lock.version = LOCK_BITSTREAM_VER;
            lock.output = self.bitstream;
            check(
                unsafe { (api.lock)(self.session, &mut *lock) },
                "read bitstream",
            )?;
            let data = if lock.data.is_null() || lock.size as usize > crate::MAX_CAPTURE_PAYLOAD {
                Vec::new()
            } else {
                unsafe { std::slice::from_raw_parts(lock.data.cast::<u8>(), lock.size as usize) }
                    .to_vec()
            };
            unsafe { (api.unlock)(self.session, self.bitstream) };
            ensure!(!data.is_empty(), "NVENC returned no usable access unit");
            let keyframe = lock.picture_type == PIC_TYPE_IDR;
            if self.video.tuning.ref_invalidation {
                if keyframe {
                    self.references.clear();
                }
                if self.references.len() == REF_FRAMES {
                    self.references.pop_front();
                }
                self.references.push_back((pts_ns, true));
            }
            Ok(Encoded {
                pts_ns,
                keyframe,
                // An IDR restarts decoding by itself.
                recovery_after: recovery_after.filter(|_| !keyframe),
                data,
            })
        })();
        unsafe { (api.unmap)(self.session, map.mapped) };
        result
    }

    fn unregister_all(&mut self) {
        for (_, registered) in self.registered.drain() {
            unsafe { (self.api.unregister)(self.session, registered) };
        }
    }
}

impl Drop for DirectEncoder {
    fn drop(&mut self) {
        let _ = self.with_context(|encoder| {
            if !encoder.session.is_null() {
                encoder.unregister_all();
                if !encoder.bitstream.is_null() {
                    unsafe { (encoder.api.destroy_bitstream)(encoder.session, encoder.bitstream) };
                }
                unsafe { (encoder.api.destroy)(encoder.session) };
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    fn video(codec: VideoCodec) -> VideoConfig {
        VideoConfig {
            width: 3840,
            height: 2160,
            fps: 120,
            bitrate_kbps: 80_000,
            encoder: Encoder::Nvenc,
            codec,
            tuning: mss_media::EncoderTuning {
                nvenc_direct: true,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn struct_versions_carry_api_12_1() {
        assert_eq!(API_VERSION, 0x0100_000c);
        assert_eq!(FUNCTION_LIST_VER, 0x7102_000c);
        assert_eq!(OPEN_SESSION_VER, 0x7101_000c);
        assert_eq!(CONFIG_VER, 0xf108_000c);
        assert_eq!(INIT_PARAMS_VER, 0xf106_000c);
        assert_eq!(PRESET_CONFIG_VER, 0xf104_000c);
        assert_eq!(RECONFIGURE_VER, 0xf101_000c);
        assert_eq!(PIC_PARAMS_VER, 0xf106_000c);
        assert_eq!(LOCK_BITSTREAM_VER, 0x7102_000c);
        assert_eq!(REGISTER_RESOURCE_VER, 0x7104_000c);
        assert_eq!(MAP_INPUT_RESOURCE_VER, 0x7104_000c);
    }

    #[test]
    fn structs_have_the_sdk_sizes_and_field_offsets() {
        // Exact SDK sizes for the structs the driver fills or that are embedded in others.
        assert_eq!(size_of::<Guid>(), 16);
        assert_eq!(size_of::<CapsParam>(), 256);
        assert_eq!(size_of::<OpenSessionParams>(), 1552);
        assert_eq!(size_of::<RcParams>(), 128);
        assert_eq!(size_of::<Config>(), 3584);
        assert_eq!(size_of::<InitParams>(), 1808);
        // The rest only need to be at least as large as the SDK's.
        assert!(size_of::<FunctionList>() >= 2552);
        assert!(size_of::<PresetConfig>() >= 5128);
        assert!(size_of::<ReconfigureParams>() >= 1824);
        assert!(size_of::<RegisterResource>() >= 1536);
        assert!(size_of::<MapInputResource>() >= 1544);
        assert!(size_of::<CreateBitstreamBuffer>() >= 776);
        assert!(size_of::<PicParams>() >= 4096);
        assert!(size_of::<LockBitstream>() >= 1544);

        assert_eq!(offset_of!(OpenSessionParams, api_version), 24);
        assert_eq!(offset_of!(RcParams, average_bit_rate), 20);
        assert_eq!(offset_of!(RcParams, vbv_buffer_size), 28);
        assert_eq!(offset_of!(RcParams, flags), 36);
        assert_eq!(offset_of!(RcParams, multi_pass), 100);
        assert_eq!(offset_of!(Config, gop_length), 20);
        assert_eq!(offset_of!(Config, rc), 40);
        assert_eq!(offset_of!(Config, codec), 168);
        assert_eq!(offset_of!(PresetConfig, config), 8);
        assert_eq!(offset_of!(InitParams, width), 36);
        assert_eq!(offset_of!(InitParams, rate_num), 52);
        assert_eq!(offset_of!(InitParams, flags), 68);
        assert_eq!(offset_of!(InitParams, config), 88);
        assert_eq!(offset_of!(InitParams, tuning), 136);
        assert_eq!(offset_of!(InitParams, buffer_format), 140);
        assert_eq!(offset_of!(ReconfigureParams, init), 8);
        assert_eq!(offset_of!(RegisterResource, resource), 24);
        assert_eq!(offset_of!(RegisterResource, buffer_format), 40);
        assert_eq!(offset_of!(MapInputResource, mapped), 24);
        assert_eq!(offset_of!(CreateBitstreamBuffer, bitstream), 16);
        assert_eq!(offset_of!(PicParams, timestamp), 24);
        assert_eq!(offset_of!(PicParams, input), 40);
        assert_eq!(offset_of!(PicParams, buffer_format), 64);
        assert_eq!(offset_of!(PicParams, picture_type), 72);
        assert_eq!(offset_of!(PicParams, codec), 80);
        assert_eq!(offset_of!(LockBitstream, size), 36);
        assert_eq!(offset_of!(LockBitstream, data), 56);
        assert_eq!(offset_of!(LockBitstream, picture_type), 64);
    }

    #[test]
    fn config_follows_the_stream_like_the_gstreamer_encoder() {
        // H.264, periodic key frames, no frame cap: CBR at the target, the preset's buffer.
        let mut config: Config = unsafe { zeroed() };
        let h264 = video(VideoCodec::H264);
        apply_config(&mut config, &h264);
        assert_eq!((config.gop_length, config.frame_interval_p), (120, 1));
        assert_eq!(config.rc.rate_control_mode, RC_CBR);
        assert_eq!(
            (config.rc.average_bit_rate, config.rc.max_bit_rate),
            (80_000_000, 80_000_000)
        );
        assert_eq!(
            (
                config.rc.vbv_buffer_size,
                config.rc.flags,
                config.rc.multi_pass
            ),
            (0, 0, 0)
        );
        assert_eq!(config.codec[H264_FLAGS], H264_REPEAT_SPSPPS);
        assert_eq!(config.codec[H264_IDR_PERIOD], 120);
        // BT.709 limited range in the VUI.
        assert_eq!(
            config.codec[H264_VUI + 2..H264_VUI + 9],
            [1, 5, 0, 1, 1, 1, 1]
        );

        // HEVC HDR with recovery on request, the frame cap and both quality settings.
        let mut config: Config = unsafe { zeroed() };
        let mut hevc = video(VideoCodec::Hevc);
        hevc.hdr = true;
        hevc.full_range = true;
        hevc.idr_on_request = true;
        hevc.frame_cap = true;
        hevc.tuning.vbv_allowance = 50;
        hevc.tuning.nvenc_spatial_aq = true;
        hevc.tuning.nvenc_multipass = true;
        apply_config(&mut config, &hevc);
        assert_eq!(config.gop_length, INFINITE_GOP);
        assert_eq!(config.codec[HEVC_IDR_PERIOD], INFINITE_GOP);
        // One frame's share of 80 Mbit at 120 FPS plus 50%: 1000 kbit.
        assert_eq!(
            (config.rc.vbv_buffer_size, config.rc.vbv_initial_delay),
            (1_000_000, 1_000_000)
        );
        assert_eq!(
            (config.rc.flags, config.rc.multi_pass),
            (RC_FLAG_ENABLE_AQ, MULTI_PASS_QUARTER)
        );
        assert_eq!(config.profile, PROFILE_HEVC_MAIN10);
        assert_eq!(
            config.codec[HEVC_FLAGS],
            HEVC_REPEAT_SPSPPS | 2 << HEVC_BIT_DEPTH_MINUS8_SHIFT
        );
        // BT.2020 PQ, never full range.
        assert_eq!(
            config.codec[HEVC_VUI + 2..HEVC_VUI + 9],
            [1, 5, 0, 1, 9, 16, 9]
        );
        assert_eq!(buffer_format(&hevc), BUFFER_FORMAT_YUV420_10BIT);

        // A live bitrate change moves the target and the one-frame buffer together.
        set_rate(&mut config.rc, &hevc, 40_000);
        assert_eq!(
            (config.rc.average_bit_rate, config.rc.vbv_buffer_size),
            (40_000_000, 500_000)
        );
        let mut full: Config = unsafe { zeroed() };
        let mut sdr = video(VideoCodec::Hevc);
        sdr.full_range = true;
        apply_config(&mut full, &sdr);
        assert_eq!(full.codec[HEVC_VUI + 4], 1);
        assert_eq!(full.profile, unsafe { zeroed() });
    }

    #[test]
    fn level_and_tier_stay_the_drivers_choice_at_4k120_main10() {
        // NV_ENC_CONFIG_H264 word 1 is the level; NV_ENC_CONFIG_HEVC words 0 and 1 are level
        // and tier. The P1 preset leaves them at autoselect, which picks the level from the
        // size, rate and bitrate (HEVC 6.1 or 6.2 at 4K120); apply_config must not pin one.
        for (codec, words) in [(VideoCodec::H264, 1..2), (VideoCodec::Hevc, 0..2)] {
            let mut config: Config = unsafe { zeroed() };
            config.codec[words.clone()].fill(0xa5);
            let mut stream = video(codec);
            stream.hdr = codec == VideoCodec::Hevc;
            stream.bitrate_kbps = 191_102;
            apply_config(&mut config, &stream);
            assert!(config.codec[words].iter().all(|&w| w == 0xa5), "{codec:?}");
        }
    }

    #[test]
    fn reference_invalidation_keeps_older_references_only_when_the_receiver_asked() {
        for (codec, max_refs, vui) in [
            (VideoCodec::H264, H264_MAX_REF_FRAMES, H264_VUI),
            (VideoCodec::Hevc, HEVC_MAX_REF_FRAMES, HEVC_VUI),
        ] {
            let mut config: Config = unsafe { zeroed() };
            let mut stream = video(codec);
            apply_config(&mut config, &stream);
            assert_eq!(
                (
                    config.codec[max_refs],
                    config.codec[vui + VUI_BITSTREAM_RESTRICTION]
                ),
                (0, 0),
                "today's stream is unchanged"
            );
            stream.tuning.ref_invalidation = true;
            apply_config(&mut config, &stream);
            assert_eq!(
                (
                    config.codec[max_refs],
                    config.codec[vui + VUI_BITSTREAM_RESTRICTION]
                ),
                (REF_FRAMES as u32, 1)
            );
        }
    }

    #[test]
    fn intra_refresh_is_set_up_only_when_negotiated_and_forced_per_picture() {
        for (codec, flags, flag, period, force) in [
            (
                VideoCodec::H264,
                H264_FLAGS,
                H264_INTRA_REFRESH,
                H264_INTRA_REFRESH_PERIOD,
                H264_FORCE_INTRA_REFRESH,
            ),
            (
                VideoCodec::Hevc,
                HEVC_FLAGS,
                HEVC_INTRA_REFRESH,
                HEVC_INTRA_REFRESH_PERIOD,
                HEVC_FORCE_INTRA_REFRESH,
            ),
        ] {
            let mut stream = video(codec);
            stream.idr_on_request = true;
            let mut config: Config = unsafe { zeroed() };
            apply_config(&mut config, &stream);
            assert_eq!(config.codec[flags] & flag, 0, "today's stream is unchanged");
            assert_eq!(config.codec[period..period + 2], [0, 0]);
            stream.tuning.intra_refresh = true;
            apply_config(&mut config, &stream);
            assert_eq!(config.codec[flags] & flag, flag);
            // A wave a minute at 120 FPS, each spread over 30 frames.
            assert_eq!(config.codec[period..period + 2], [7200, 30]);
            assert_eq!(config.gop_length, INFINITE_GOP);
            let mut picture: Box<PicParams> = Box::new(unsafe { zeroed() });
            force_refresh(&mut picture, &stream);
            assert_eq!(picture.codec[force], 30);
            assert_eq!(picture.codec.iter().filter(|&&w| w != 0).count(), 1);
        }
        let mut slow = video(VideoCodec::H264);
        slow.fps = 5;
        assert_eq!(refresh_frames(&slow), 2);
        // The host sets both: a wave starts on the frame that dropped the lost references.
        let mut both = video(VideoCodec::Hevc);
        both.idr_on_request = true;
        both.tuning.intra_refresh = true;
        both.tuning.ref_invalidation = true;
        let mut config: Config = unsafe { zeroed() };
        apply_config(&mut config, &both);
        assert_eq!(config.codec[HEVC_MAX_REF_FRAMES], REF_FRAMES as u32);
        assert_eq!(
            config.codec[HEVC_FLAGS] & HEVC_INTRA_REFRESH,
            HEVC_INTRA_REFRESH
        );
    }

    #[test]
    fn a_loss_report_is_an_idr_on_every_encoder_but_the_direct_one() {
        // GStreamer NVENC, VA-API and software encoders: only the IDR request exists.
        let idrs = Arc::new(AtomicU32::new(0));
        let count = idrs.clone();
        let plain = KeyframeRequester::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
            Ok(())
        });
        plain.lost_after(5).unwrap();
        assert_eq!(idrs.load(Ordering::Relaxed), 1);
        // The direct encoder keeps the earliest loss for its next frame and asks for no IDR.
        let controls = Arc::new(Controls::default());
        let direct = requester(controls.clone());
        direct.lost_after(30).unwrap();
        direct.lost_after(20).unwrap();
        assert_eq!(controls.lost_after.load(Ordering::Relaxed), 20);
        assert!(!controls.idr.load(Ordering::Relaxed));
        direct.request().unwrap();
        assert!(controls.idr.load(Ordering::Relaxed));
    }

    #[test]
    fn a_loss_is_repaired_from_an_older_reference_or_falls_back_to_an_idr() {
        let mut held = VecDeque::from([(10, true), (20, true), (30, true), (40, true)]);
        // Frames after 20 are lost: 30 and 40 go, 10 and 20 stay as references.
        assert_eq!(plan_repair(&held, 20), Repair::Invalidate(vec![30, 40]));
        assert_eq!(plan_repair(&held, 25), Repair::Invalidate(vec![30, 40]));
        // Nothing newer was encoded: the next frame is a recovery point as it is.
        assert_eq!(plan_repair(&held, 40), Repair::Invalidate(vec![]));
        // The loss began before the oldest held reference, or none is held (the receiver
        // did not ask for invalidation, or nothing was encoded since the last IDR).
        assert_eq!(plan_repair(&held, 9), Repair::Idr);
        assert_eq!(plan_repair(&VecDeque::new(), 20), Repair::Idr);
        // A frame invalidated before is not invalidated again.
        held[2].1 = false;
        assert_eq!(plan_repair(&held, 20), Repair::Invalidate(vec![40]));
    }

    #[test]
    fn initialize_parameters_carry_the_mode_and_split_frame_choice() {
        let mut hevc = video(VideoCodec::Hevc);
        hevc.fps_millis = Some(119_880);
        let mut config: Config = unsafe { zeroed() };
        let init = init_params(&hevc, 2, &mut config);
        assert_eq!(init.version, INIT_PARAMS_VER);
        assert_eq!(
            (init.encode_guid, init.preset_guid),
            (CODEC_HEVC, PRESET_P1)
        );
        assert_eq!(
            (init.width, init.height, init.rate_num, init.rate_den),
            (3840, 2160, 120_000, 1001)
        );
        assert_eq!(
            (init.enable_ptd, init.enable_async, init.tuning),
            (1, 0, TUNING_ULTRA_LOW_LATENCY)
        );
        assert_eq!(init.buffer_format, BUFFER_FORMAT_NV12);
        assert_eq!(init.config, &mut config as *mut Config);
        assert_eq!(init.flags, SPLIT_AUTO_FORCED << INIT_FLAG_SPLIT_SHIFT);

        // One engine (the RTX 3090), 4K60, below 4K, or the setting Off: no split.
        assert_eq!(split_mode(&hevc, 1), SPLIT_DISABLED);
        assert_eq!(
            split_mode(
                &VideoConfig {
                    fps: 60,
                    ..hevc.clone()
                },
                2
            ),
            SPLIT_DISABLED
        );
        assert_eq!(
            split_mode(
                &VideoConfig {
                    width: 2560,
                    height: 1440,
                    ..hevc.clone()
                },
                2
            ),
            SPLIT_DISABLED
        );
        let mut off = hevc.clone();
        off.tuning.nvenc_split_off = true;
        assert_eq!(split_mode(&off, 3), SPLIT_DISABLED);
        assert_eq!(
            split_mode(
                &VideoConfig {
                    fps: 90,
                    ..hevc.clone()
                },
                3
            ),
            SPLIT_AUTO_FORCED
        );
        // H.264 cannot split: the field is left alone.
        assert_eq!(
            init_params(&video(VideoCodec::H264), 2, &mut config).flags,
            0
        );
    }

    #[test]
    fn the_direct_backend_is_chosen_only_when_set_and_falls_back_on_failure() {
        let hevc = video(VideoCodec::Hevc);
        assert!(wanted(&hevc, &Encoder::Nvenc, true));
        assert!(wanted(&video(VideoCodec::H264), &Encoder::Nvenc, true));
        // The default setting, system-memory frames, another encoder and AV1 stay on GStreamer.
        assert!(!wanted(
            &VideoConfig {
                tuning: Default::default(),
                ..hevc.clone()
            },
            &Encoder::Nvenc,
            true
        ));
        assert!(!wanted(&hevc, &Encoder::Nvenc, false));
        assert!(!wanted(&hevc, &Encoder::Software, true));
        assert!(!wanted(&video(VideoCodec::Av1), &Encoder::Nvenc, true));

        assert_eq!(select(true, || Ok(7)), Some(7));
        assert_eq!(select(true, || -> Result<i32> { bail!("no driver") }), None);
        let mut opened = false;
        assert_eq!(
            select(false, || {
                opened = true;
                Ok(7)
            }),
            None
        );
        assert!(!opened);
        // A host without the driver library fails by name, which `select` turns into the fallback.
        let error = load(c"libmygs-no-such-encoder.so").err().unwrap();
        assert!(format!("{error:#}").contains("not installed"));
        assert!(
            check(15, "open session")
                .unwrap_err()
                .to_string()
                .contains("invalid version (15)")
        );
    }

    unsafe extern "C" {
        fn gst_cuda_load_library() -> gst::glib::ffi::gboolean;
        fn gst_cuda_context_new(device: u32) -> *mut gst::ffi::GstObject;
        fn gst_context_new_cuda_context(
            context: *mut gst::ffi::GstObject,
        ) -> *mut gst::ffi::GstContext;
        fn gst_cuda_buffer_pool_new(
            context: *mut gst::ffi::GstObject,
        ) -> *mut gst::ffi::GstBufferPool;
    }

    /// Hardware check on an NVIDIA host, a few small frames per codec:
    /// `cargo test -p mss-capture --lib nvenc_direct_hardware -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn nvenc_direct_hardware() {
        use gst::glib::translate::FromGlibPtrFull;
        use gst::prelude::*;
        gst::init().unwrap();
        assert!(unsafe { gst_cuda_load_library() } != 0, "no CUDA driver");
        let cuda = unsafe { gst_cuda_context_new(0) };
        assert!(!cuda.is_null());
        let context = unsafe { gst::Context::from_glib_full(gst_context_new_cuda_context(cuda)) };
        for (codec, ten_bit) in [
            (VideoCodec::H264, false),
            (VideoCodec::Hevc, false),
            (VideoCodec::Hevc, true),
        ] {
            let video = VideoConfig {
                width: 640,
                height: 360,
                fps: 60,
                bitrate_kbps: 5000,
                ten_bit,
                idr_on_request: true,
                frame_cap: true,
                ..video(codec)
            };
            let mut encoder = DirectEncoder::open(&video, &context).unwrap();
            println!(
                "{codec:?} ten_bit={ten_bit}: engines and split {:?}",
                encoder.split_frame()
            );
            let caps = gst::Caps::builder("video/x-raw")
                .features(["memory:CUDAMemory"])
                .field("format", if ten_bit { "P010_10LE" } else { "NV12" })
                .field("width", 640)
                .field("height", 360)
                .field("framerate", gst::Fraction::new(60, 1))
                .build();
            let info = gst_video::VideoInfo::from_caps(&caps).unwrap();
            let pool: gst::BufferPool =
                unsafe { gst::BufferPool::from_glib_full(gst_cuda_buffer_pool_new(cuda)) };
            let mut config = pool.config();
            config.set_params(Some(&caps), info.size() as u32, 2, 4);
            pool.set_config(config).unwrap();
            pool.set_active(true).unwrap();
            let (bitrate, keyframe) = (encoder.bitrate_control(), encoder.keyframe_requester());
            let mut stream = Vec::new();
            for index in 0..8u64 {
                if index == 4 {
                    bitrate.set(2000).unwrap();
                    keyframe.request().unwrap();
                }
                let mut buffer = pool.acquire_buffer(None).unwrap();
                buffer
                    .get_mut()
                    .unwrap()
                    .set_pts(gst::ClockTime::from_mseconds(index * 16 + 1));
                let sample = gst::Sample::builder().buffer(&buffer).caps(&caps).build();
                let unit = encoder.encode(&sample).unwrap();
                println!(
                    "  frame {index}: {} bytes key={} head={:02x?}",
                    unit.data.len(),
                    unit.keyframe,
                    &unit.data[..6]
                );
                assert_eq!(unit.pts_ns, (index * 16 + 1) * 1_000_000);
                assert_eq!(unit.data[..4], [0, 0, 0, 1]);
                assert_eq!(unit.keyframe, index == 0 || index == 4, "frame {index}");
                stream.extend(unit.data);
            }
            // With MYGS_NVENC_DUMP=<directory> the streams are kept for ffprobe.
            if let Ok(directory) = std::env::var("MYGS_NVENC_DUMP") {
                let name = format!("{codec:?}-{}.bin", if ten_bit { 10 } else { 8 }).to_lowercase();
                std::fs::write(std::path::Path::new(&directory).join(name), stream).unwrap();
            }
            assert_eq!(encoder.config.rc.average_bit_rate, 2_000_000);
            drop(encoder);
            pool.set_active(false).unwrap();
        }
        unsafe { gst::ffi::gst_object_unref(cuda.cast()) };
    }

    /// Reference invalidation on an NVIDIA host: frames 3 and 4 are reported lost and frame 5
    /// must be a recovery point, then a loss older than the kept references gives an IDR.
    /// The same holds with intra refresh, whose wave may only start on such a recovery point.
    /// `cargo test -p mss-capture --lib nvenc_invalidation_hardware -- --ignored --nocapture`.
    /// With MYGS_NVENC_DUMP=<directory> the stream without the lost frames is kept, to decode.
    #[test]
    #[ignore]
    fn nvenc_invalidation_hardware() {
        use gst::glib::translate::FromGlibPtrFull;
        use gst::prelude::*;
        gst::init().unwrap();
        assert!(unsafe { gst_cuda_load_library() } != 0, "no CUDA driver");
        let cuda = unsafe { gst_cuda_context_new(0) };
        assert!(!cuda.is_null());
        let context = unsafe { gst::Context::from_glib_full(gst_context_new_cuda_context(cuda)) };
        let pts = |index: u64| (index * 16 + 1) * 1_000_000;
        for (codec, refresh) in [
            (VideoCodec::H264, false),
            (VideoCodec::Hevc, false),
            (VideoCodec::H264, true),
            (VideoCodec::Hevc, true),
        ] {
            let mut video = VideoConfig {
                width: 640,
                height: 360,
                fps: 60,
                bitrate_kbps: 5000,
                idr_on_request: true,
                frame_cap: true,
                ..video(codec)
            };
            video.tuning.ref_invalidation = true;
            video.tuning.intra_refresh = refresh;
            let mut encoder = DirectEncoder::open(&video, &context).unwrap();
            let caps = gst::Caps::builder("video/x-raw")
                .features(["memory:CUDAMemory"])
                .field("format", "NV12")
                .field("width", 640)
                .field("height", 360)
                .field("framerate", gst::Fraction::new(60, 1))
                .build();
            let info = gst_video::VideoInfo::from_caps(&caps).unwrap();
            let pool: gst::BufferPool =
                unsafe { gst::BufferPool::from_glib_full(gst_cuda_buffer_pool_new(cuda)) };
            let mut config = pool.config();
            config.set_params(Some(&caps), info.size() as u32, 2, 4);
            pool.set_config(config).unwrap();
            pool.set_active(true).unwrap();
            let requester = encoder.keyframe_requester();
            let mut received = Vec::new();
            for index in 0..12u64 {
                match index {
                    5 => requester.lost_after(pts(2)).unwrap(),
                    // Frame 1 left the kept references long ago.
                    10 => requester.lost_after(pts(1)).unwrap(),
                    _ => {}
                }
                let mut buffer = pool.acquire_buffer(None).unwrap();
                buffer
                    .get_mut()
                    .unwrap()
                    .set_pts(gst::ClockTime::from_nseconds(pts(index)));
                let sample = gst::Sample::builder().buffer(&buffer).caps(&caps).build();
                let unit = encoder.encode(&sample).unwrap();
                println!(
                    "  {codec:?} refresh={refresh} frame {index}: {} bytes key={} recovery_after={:?}",
                    unit.data.len(),
                    unit.keyframe,
                    unit.recovery_after
                );
                assert_eq!(unit.keyframe, index == 0 || index == 10, "frame {index}");
                assert_eq!(
                    unit.recovery_after,
                    (index == 5).then(|| pts(2)),
                    "frame {index}"
                );
                if !(3..5).contains(&index) {
                    received.extend(unit.data);
                }
            }
            if let Ok(directory) = std::env::var("MYGS_NVENC_DUMP") {
                let name = format!("{codec:?}-invalidated-{refresh}.bin").to_lowercase();
                std::fs::write(std::path::Path::new(&directory).join(name), received).unwrap();
            }
            drop(encoder);
            pool.set_active(false).unwrap();
        }
        unsafe { gst::ffi::gst_object_unref(cuda.cast()) };
    }
}
