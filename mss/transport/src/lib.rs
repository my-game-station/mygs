//! Independent MyGS transport. Host identity is authenticated using an explicitly
//! trusted certificate; client authorization is an application responsibility.
mod identity;
mod media;
mod wire;
pub use bytes;
pub use identity::*;
pub use media::*;
mod delivery;
mod drop_report;
pub use delivery::{
    AUDIO_REORDER_GRACE, DeliveryReport, DeliveryWindow, GapVerdict, LossEvidence, REORDER_MEMORY,
    ReorderSeen, audio_loss_evidence, gap_verdict,
};
pub use drop_report::*;
pub use quinn;
pub use wire::{
    AUDIO_BITSTREAM_CAPABILITY, AUDIO_FEC_RS_CAPABILITY, AUDIO_FRAME_CAPABILITY,
    AUDIO_LAYOUT_CAPABILITY, AUDIO_OFF_CAPABILITY, CAPTURE_FALLBACK_CAPABILITY, CHROMA_444_PREFIX,
    CONTINUED_EXIT_CODE, CONTINUED_ON, CONTROL_TIMEOUT, DECODE_SLICES_PREFIX,
    DROP_EVENTS_CAPABILITY, FEC_RS_CAPABILITY, FOLLOW_LAUNCH_CAPABILITY, FRACTIONAL_FPS_CAPABILITY,
    FRAME_TIMING_CAPABILITY, FRAME_TIMING_V2_CAPABILITY, FULL_RANGE_CAPABILITY,
    GAME_READY_PROGRESS_CAPABILITY, GAME_READY_PROGRESS_VERSION, GAME_READY_TIMEOUT,
    HDR_METADATA_CAPABILITY, INTRA_REFRESH_CAPABILITY, LAUNCH_SCREEN_CAPABILITY,
    LAUNCH_UPDATE_FRAMES, LAUNCH_UPDATE_PROGRESS_CAPABILITY, LIVE_FORMAT_CAPABILITY,
    MAX_BITRATE_PREFIX, MAX_CONTROL, MAX_PACKET_PREFIX, PACKET_SIZE_CAPABILITY,
    REF_INVALIDATE_CAPABILITY, REVOKED_EXIT_CODE, Revoked, STREAM_DELIVERY_CAPABILITY,
    STREAM_STATS_CAPABILITY, TEN_BIT_SDR_CAPABILITY, VIDEO_OFFER_DECODE_CAPABILITY, continued_on,
    decode_reply, encode_bounded, encode_control, has_stream_delivery_fields, is_revoked,
    omit_audio_fec_field, omit_fec_rs_field, omit_fractional_fps_field,
    omit_stream_delivery_fields, omit_stream_stats_fields, omit_unsupported_audio_output,
    omit_unsupported_audio_stream_fields, omit_unsupported_colour_options, omit_unsupported_follow,
    omit_unsupported_receiver_fields, read_bounded, read_bounded_frame, read_event_json,
    read_event_json_or_end, read_json, request, request_bounded, request_stream,
    set_frame_timing_fields, wants_audio_output, wants_colour_options, write_bounded,
    write_event_json, write_json,
};
mod close_reason;
mod connect_stage;
pub use connect_stage::ConnectStage;
mod quality_refusal;
pub use close_reason::CloseReason;
pub use quality_refusal::QualityRefusal;
mod fec;
mod fec_rs;
pub use fec::*;
pub use fec_rs::FEC_RS_MAX_SOURCE;
mod au;
pub use au::*;
mod native_hid;
pub use native_hid::*;

pub mod connection_test;
pub mod cursor;
pub mod display;
pub mod feature;
pub mod group;
pub mod reach;
pub mod reach_hints;

pub mod av1_recovery;
pub mod h264_recovery;
pub mod hevc_recovery;

mod client_socket;
pub use client_socket::{
    DATAGRAM_RECEIVE_WINDOW_BYTES, SocketReceiveBudget, UDP_RECEIVE_BUFFER_REQUEST_BYTES,
    server_udp_socket,
};

mod media_crypto;
pub use media_crypto::{
    HostKeys, MEDIA_AEAD_CAPABILITY, MEDIA_AEAD_CHACHA, MEDIA_AEAD_ON, MediaCipher, ReceiverKeys,
    TAG_LEN as MEDIA_TAG_LEN, receiver_entries as media_aead_entries,
};
mod media_udp;
pub use media_udp::{
    LARGE_PACKET, MIN_PACKET, MediaQos, STANDARD_PACKET, UDP_TOKEN_LEN, UdpMediaBatch,
    UdpMediaClient, UdpMediaServer, UdpMediaStats, media_local,
};

mod pacer;
pub use pacer::Pacer;

mod burst_period;
pub mod matrix_rx;
pub use burst_period::{BurstPeriod, recurring_period};
mod stream_stats;
pub use stream_stats::*;
