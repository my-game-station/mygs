pub mod capture_fallback;
pub mod clipboard;
pub mod connect_stages;
pub mod controllers_only;
pub mod cursor;
pub mod decode_offer;
pub mod decoder_failure;
pub mod decoder_memory;
pub mod exit;
pub mod health;
pub mod input_scope;
pub mod local_stream;
pub mod media_datagrams;
pub mod microphone;
pub mod pad_combos;
pub mod platform;
pub mod resolution_follow;
pub mod surviving;
pub mod usb_forward;
mod video_demand;
pub mod video_watchdog;
pub mod watch;
pub mod wifi_guard;
use anyhow::{Context, Result};
use myinput::InputState;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

/// A host connection and this device's end of it over loopback QUIC, both endpoints kept.
#[cfg(test)]
pub struct Link {
    pub server: mss_transport::quinn::Endpoint,
    pub client: mss_transport::quinn::Endpoint,
    pub host: mss_transport::quinn::Connection,
    pub device: mss_transport::quinn::Connection,
}
#[cfg(test)]
pub async fn link() -> Result<Link> {
    use mss_transport::{ServerIdentity, bind_server, connect};
    let identity = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let accepting = async {
        let connecting = server.accept().await.context("missing peer")?;
        connecting.await.map_err(anyhow::Error::from)
    };
    let (client, host) = tokio::join!(
        connect(server.local_addr()?, identity.certificate_der()),
        accepting
    );
    let (client, device) = client?;
    Ok(Link {
        server,
        client,
        host: host?,
        device,
    })
}

/// Combine shared desktop input and keep each seated gamepad in its own slot.
pub fn merge_inputs(devices: &[(Option<u8>, InputState)]) -> Result<InputState> {
    let mut result = InputState::default();
    let mut keys = BTreeSet::new();
    let (mut hi_res, mut any_hi_res) = ([0i32; 2], false);
    for (slot, state) in devices {
        state.validate()?;
        if let Some(slot) = slot {
            result.controllers.push(myinput::ControllerSnapshot {
                slot: *slot,
                generation: 1,
                state: state.controller.clone(),
            });
        }
        keys.extend(state.keyboard_keys.iter().copied());
        result.mouse_buttons |= state.mouse_buttons;
        for i in 0..2 {
            result.mouse_delta[i] = result.mouse_delta[i]
                .saturating_add(state.mouse_delta[i])
                .clamp(-32767, 32767);
            result.mouse_scroll[i] = result.mouse_scroll[i]
                .saturating_add(state.mouse_scroll[i])
                .clamp(-32767, 32767);
        }
        // A device without finer scroll joins the hi-res sum with its whole notches.
        any_hi_res |= state.scroll_hi_res.is_some();
        let own = state
            .scroll_hi_res
            .unwrap_or(state.mouse_scroll.map(|n| n * 120));
        for i in 0..2 {
            hi_res[i] = hi_res[i]
                .saturating_add(own[i])
                .clamp(-myinput::MAX_HI_RES_SCROLL, myinput::MAX_HI_RES_SCROLL);
        }
        // One touchscreen owns contact IDs for now, rather than aliasing different devices.
        if result.touches.is_empty() && !state.touches.is_empty() {
            result.touches = state.touches.clone();
        }
    }
    result.keyboard_keys = keys.into_iter().take(128).collect();
    result.scroll_hi_res = any_hi_res.then_some(hi_res);
    result.validate()?;
    Ok(result)
}
const REORDER_DELAY: Duration = Duration::from_millis(25);
const MAX_CHUNKS: usize = 64;
const MAX_BYTES: usize = 8 * 1024 * 1024;
#[derive(Debug, Clone)]
pub struct DecodedBuffer {
    pub pts_ns: Option<u64>,
    pub payload: Vec<u8>,
}
/// Bounded in-order delivery with a short gap deadline. Lost chunks are skipped only
/// after waiting for reordering; late/replayed chunks never enter decoder byte streams.
#[derive(Default)]
pub struct OrderedMedia {
    next: u64,
    exhausted: bool,
    pending: BTreeMap<u64, (Instant, Vec<u8>)>,
    timestamps: BTreeMap<u64, Option<u64>>,
    bytes: usize,
    diagnostic_epoch: Option<u64>,
    late_packets: u64,
    duplicate_packets: u64,
    budget_dropped: u64,
}

impl OrderedMedia {
    fn trace(&self, reason: &str, id: u64, pts_ns: Option<u64>) {
        if let Some(epoch) = self.diagnostic_epoch {
            mss_media::diagnostics::event(
                || serde_json::json!({"stage":"ordering","reason":reason,"epoch":epoch,"frame_id":id,"pts_ns":pts_ns,"expected_id":self.next}),
                None,
            );
        }
    }

    #[cfg(test)]
    pub fn push(&mut self, id: u64, data: Vec<u8>, now: Instant) {
        self.push_timed(id, None, data, now);
    }
    pub fn push_timed(&mut self, id: u64, pts_ns: Option<u64>, data: Vec<u8>, now: Instant) {
        let rejected = if self.exhausted {
            Some("sequence_exhausted")
        } else if id < self.next {
            Some("late")
        } else if self.pending.contains_key(&id) {
            Some("duplicate")
        } else if data.len() > MAX_BYTES {
            Some("oversize")
        } else {
            None
        };
        if let Some(reason) = rejected {
            match reason {
                "late" => self.late_packets += 1,
                "duplicate" => self.duplicate_packets += 1,
                _ => self.budget_dropped += 1,
            }
            self.trace(reason, id, pts_ns);
            return;
        }
        while self.pending.len() >= MAX_CHUNKS || self.bytes + data.len() > MAX_BYTES {
            // An expected/nearby chunk may replace the furthest future chunk;
            // far-future traffic must never evict the decoder's head.
            let Some((&last, _)) = self.pending.last_key_value() else {
                return;
            };
            if id >= last {
                self.budget_dropped += 1;
                self.trace("budget_rejected", id, pts_ns);
                return;
            }
            if let Some((_, discarded)) = self.pending.remove(&last) {
                self.budget_dropped += 1;
                self.trace(
                    "budget_evicted",
                    last,
                    self.timestamps.get(&last).copied().flatten(),
                );
                self.bytes -= discarded.len();
                self.timestamps.remove(&last);
            }
        }
        self.trace(
            if id == self.next {
                "accepted"
            } else {
                "waiting_gap"
            },
            id,
            pts_ns,
        );
        self.bytes += data.len();
        self.pending.insert(id, (now, data));
        self.timestamps.insert(id, pts_ns);
    }
    /// `evidence` describes the missing ids before the first held chunk; the default
    /// evidence keeps the fixed wait.
    pub fn drain_timed(
        &mut self,
        now: Instant,
        wait: Duration,
        evidence: &mut dyn FnMut(std::ops::Range<u64>) -> mss_transport::LossEvidence,
    ) -> Vec<(u64, DecodedBuffer)> {
        use mss_transport::GapVerdict;
        let mut ready = vec![];
        loop {
            if let Some((_, data)) = self.pending.remove(&self.next) {
                self.bytes -= data.len();
                ready.push((
                    self.next,
                    DecodedBuffer {
                        pts_ns: self.timestamps.remove(&self.next).flatten(),
                        payload: data,
                    },
                ));
                if let Some(next) = self.next.checked_add(1) {
                    self.next = next;
                } else {
                    self.exhausted = true;
                    break;
                }
                continue;
            }
            let Some((&first, (arrival, _))) = self.pending.first_key_value() else {
                break;
            };
            let waited = now.saturating_duration_since(*arrival);
            let verdict = mss_transport::gap_verdict(waited, wait, evidence(self.next..first));
            if verdict == GapVerdict::Wait && self.pending.len() < MAX_CHUNKS {
                break;
            }
            self.trace(
                if verdict == GapVerdict::EarlyLoss {
                    "gap_early_loss"
                } else {
                    "gap_skipped"
                },
                first,
                self.timestamps.get(&first).copied().flatten(),
            );
            self.next = first;
        }
        ready
    }
    /// Held ids with their arrival, for the audio gap rule.
    fn held(&self) -> Vec<(u64, Instant)> {
        self.pending
            .iter()
            .map(|(id, (at, _))| (*id, *at))
            .collect()
    }
    #[cfg(test)]
    pub fn drain_identified(&mut self, now: Instant) -> Vec<(u64, Vec<u8>)> {
        self.drain_timed(now, REORDER_DELAY, &mut |_| Default::default())
            .into_iter()
            .map(|(id, buffer)| (id, buffer.payload))
            .collect()
    }
    #[cfg(test)]
    pub fn drain(&mut self, now: Instant) -> Vec<Vec<u8>> {
        self.drain_identified(now)
            .into_iter()
            .map(|(_, data)| data)
            .collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selected_gamepads_keep_distinct_slots_and_share_desktop_input() {
        let pad = InputState {
            controller: myinput::ControllerState {
                left_stick: [0.7, 0.],
                buttons: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        let keyboard = InputState {
            keyboard_keys: vec![30, 31],
            ..Default::default()
        };
        let mouse = InputState {
            keyboard_keys: vec![30],
            mouse_delta: [4, -2],
            mouse_buttons: 1,
            ..Default::default()
        };
        let mut other = pad.clone();
        other.controller.buttons = 2;
        other.controller.left_stick[0] = -0.4;
        let merged = merge_inputs(&[
            (Some(1), pad),
            (None, keyboard),
            (Some(3), other),
            (None, mouse),
        ])
        .unwrap();
        assert_eq!(merged.controller, Default::default());
        assert_eq!(
            merged
                .controllers
                .iter()
                .map(|c| (c.slot, c.state.buttons, c.state.left_stick[0]))
                .collect::<Vec<_>>(),
            [(1, 1, 0.7), (3, 2, -0.4)]
        );
        assert_eq!(merged.keyboard_keys, vec![30, 31]);
        assert_eq!(merged.mouse_delta, [4, -2]);
    }
    #[test]
    fn reorder_waits_for_gaps_and_never_appends_old_chunks() {
        let now = Instant::now();
        let mut rx = OrderedMedia::default();
        rx.push(1, b"b".to_vec(), now);
        assert!(rx.drain(now).is_empty());
        rx.push(0, b"a".to_vec(), now);
        assert_eq!(rx.drain(now), vec![b"a".to_vec(), b"b".to_vec()]);
        rx.push(4, b"e".to_vec(), now);
        assert!(rx.drain(now).is_empty());
        assert_eq!(
            rx.drain(now + Duration::from_millis(26)),
            vec![b"e".to_vec()]
        );
        rx.push(3, b"d".to_vec(), now);
        assert!(rx.drain(now).is_empty());
    }
    #[test]
    fn reorder_is_bounded_and_does_not_reset_on_duplicate() {
        let now = Instant::now();
        let mut rx = OrderedMedia::default();
        rx.push(0, b"a".to_vec(), now);
        rx.push(0, b"bad".to_vec(), now);
        assert_eq!(rx.drain(now), vec![b"a".to_vec()]);
        for id in 10..1000 {
            rx.push(id, vec![0; 4096], now);
        }
        assert!(rx.pending.len() <= MAX_CHUNKS);
        assert!(rx.bytes <= MAX_BYTES);
        assert!(!rx.drain(now + Duration::from_millis(26)).is_empty());
    }
}

/// Accumulates type-B multitouch or a single direct touch device using its actual
/// calibration. No touchpad-to-mouse emulation or uncalibrated coordinate guessing.
#[derive(Default)]
pub struct TouchReader {
    slot: u8,
    contacts: BTreeMap<u8, myinput::TouchContact>,
    single: Option<myinput::TouchContact>,
    single_position: [f32; 2],
    multi_mode: bool,
}
impl TouchReader {
    pub fn event(&mut self, event_type: u16, code: u16, value: i32, range: Option<(i32, i32)>) {
        if event_type == 0 && code == 3 {
            self.contacts.clear();
            self.single = None;
            return;
        }
        if event_type == 1 && code == 330 {
            if value == 0 {
                self.single = None;
            } else {
                self.single = Some(myinput::TouchContact {
                    id: 0,
                    x: self.single_position[0],
                    y: self.single_position[1],
                    pressure: 1.,
                });
            }
        }
        if event_type != 3 {
            return;
        }
        if code == 47 {
            self.multi_mode = true;
            self.slot = value.clamp(0, 255) as u8;
            return;
        }
        if self.slot >= 10 {
            return;
        }
        if code == 57 {
            self.multi_mode = true;
            if value < 0 {
                self.contacts.remove(&self.slot);
            } else {
                self.contacts.insert(
                    self.slot,
                    myinput::TouchContact {
                        id: self.slot,
                        x: 0.,
                        y: 0.,
                        pressure: 1.,
                    },
                );
            }
            return;
        }
        let Some((min, max)) = range else {
            return;
        };
        let normalized = myinput::normalize_axis(value, min, max, true);
        match code {
            0 => self.single_position[0] = normalized,
            1 => self.single_position[1] = normalized,
            _ => {}
        }
        if let Some(contact) = self.contacts.get_mut(&self.slot) {
            match code {
                53 => contact.x = normalized,
                54 => contact.y = normalized,
                58 => contact.pressure = normalized,
                _ => {}
            }
        }
        if let Some(contact) = &mut self.single {
            match code {
                0 => contact.x = normalized,
                1 => contact.y = normalized,
                24 => contact.pressure = normalized,
                _ => {}
            }
        }
    }
    pub fn contacts(&self) -> Vec<myinput::TouchContact> {
        if self.multi_mode {
            self.contacts.values().cloned().collect()
        } else {
            self.single.iter().cloned().collect()
        }
    }
}
#[cfg(test)]
mod touch_tests {
    use super::*;
    #[test]
    fn calibrates_multitouch_and_releases_departed_contacts() {
        let mut t = TouchReader::default();
        t.event(3, 47, 2, None);
        t.event(3, 57, 500, None);
        t.event(3, 53, 1000, Some((0, 2000)));
        t.event(3, 54, 750, Some((0, 1000)));
        assert_eq!(t.contacts()[0].id, 2);
        assert_eq!(t.contacts()[0].x, 0.5);
        assert_eq!(t.contacts()[0].y, 0.75);
        t.event(3, 57, -1, None);
        assert!(t.contacts().is_empty());
        t.event(3, 47, 20, None);
        t.event(3, 57, 4, None);
        assert!(t.contacts().is_empty());
    }
}
#[cfg(test)]
mod touch_order_tests {
    use super::*;
    #[test]
    fn single_touch_keeps_coordinates_reported_before_button_down() {
        let mut t = TouchReader::default();
        t.event(3, 0, 400, Some((0, 1000)));
        t.event(3, 1, 600, Some((0, 1000)));
        t.event(1, 330, 1, None);
        assert_eq!(t.contacts()[0].x, 0.4);
        assert_eq!(t.contacts()[0].y, 0.6);
    }
}
#[cfg(test)]
mod saturation_tests {
    use super::*;
    #[test]
    fn late_expected_chunk_is_not_discarded_for_far_future_backlog() {
        let now = Instant::now();
        let mut rx = OrderedMedia::default();
        for id in 10..74 {
            rx.push(id, b"future".to_vec(), now);
        }
        rx.push(0, b"head".to_vec(), now);
        assert_eq!(rx.drain(now).first(), Some(&b"head".to_vec()));
    }
}

/// The diagnostics recorder, and on a local stream (or `MYGS_AUDIO_STATS`) the receive time
/// of each common-clock access unit.
pub fn diagnostic_observer() -> Option<mss_transport::ReassemblyObserver> {
    let recorder = mss_media::diagnostics::active();
    let times = local_stream::stage_times();
    (recorder.is_some() || times).then(|| {
        std::sync::Arc::new(move |event: mss_transport::ReassemblyEvent| {
            if times && event.stage == "access_unit" && event.reason == "complete" {
                local_stream::received(event.age_ns);
            }
            if let Some(recorder) = &recorder
                && recorder.is_recording()
                && let Ok(value) = serde_json::to_value(event)
            {
                recorder.record(value, None);
            }
        }) as mss_transport::ReassemblyObserver
    })
}
pub struct SessionMedia {
    pub delivery: Option<mss_transport::DeliveryWindow>,
    epoch: u64,
    input_epoch: u64,
    stream_format: Option<mygs_host::StreamFormat>,
    codec: mss_media::VideoCodec,
    ordered: [OrderedMedia; 2],
    feedback_id: Option<u64>,
    motion_id: Option<u64>,
    fec: mss_transport::FecDecoder,
    repairs: u64,
    ivf: Option<mss_media::IvfPlayback>,
    opus: Option<mss_audio::OpusDecoder>,
    audio_layout: mss_audio::AudioLayout,
    /// The negotiated Opus frame duration, 5 or 10 ms.
    audio_frame_ms: u8,
    next_audio_id: u64,
    require_source_clock: bool,
    last_pts: [Option<u64>; 2],
    presentation_offset: u64,
    presentation_end: u64,
    access_units: Option<mss_transport::AccessUnitReassembler>,
    audio_delay_samples: u32,
    priming_samples_remaining: u32,
    next_video_id: u64,
    pub matrix: Option<mss_transport::matrix_rx::MatrixRx>,
    late_window: Duration,
    early_loss: bool,
    reorder: mss_transport::ReorderSeen,
    audio_reorder: mss_transport::ReorderSeen,
    /// Whether the frame given to `accept` came over UDP; the datagram reader sets it.
    pub via_udp: bool,
    recovery: Option<Recovery>,
    /// The host lists `ref-invalidate-v1` and the owner chose Invalidate: lost frames are
    /// reported and decoding resumes at the recovery point the host names.
    pub ref_invalidation: bool,
    /// First unit of a loss the decoder can still recover from: every unit before it was
    /// decoded. None at startup and after a codec rejection, where only a keyframe helps.
    lost_from: Option<u64>,
    lost_reports: u8,
    /// The host's `(first, at)`: unit `at` references no unit from `first` on.
    recovery_point: Option<(u64, u64)>,
    audio_diagnostics: Option<mss_media::audio_diagnostics::AudioDiagnostics>,
}

/// Loss gate for the stream's codec: H.264 restores cached parameter sets on an IDR,
/// HEVC and AV1 wait for a self-contained restart picture.
enum Recovery {
    H264(mss_transport::h264_recovery::VideoRecovery),
    Keyframe(mss_transport::hevc_recovery::KeyframeGate, &'static str),
}
impl Recovery {
    fn for_codec(codec: mss_media::VideoCodec) -> Self {
        use mss_transport::hevc_recovery::KeyframeGate;
        match codec {
            mss_media::VideoCodec::H264 => Self::H264(Default::default()),
            mss_media::VideoCodec::Hevc => Self::Keyframe(KeyframeGate::hevc(), "hevc_irap"),
            mss_media::VideoCodec::Av1 => Self::Keyframe(KeyframeGate::av1(), "av1_key_frame"),
        }
    }
    fn policy(&self) -> &'static str {
        match self {
            Self::H264(_) => "h264_validated_idr",
            Self::Keyframe(_, policy) => policy,
        }
    }
    fn ready(&self) -> bool {
        match self {
            Self::H264(gate) => gate.ready(),
            Self::Keyframe(gate, _) => gate.ready(),
        }
    }
    fn discontinuity(&mut self) {
        match self {
            Self::H264(gate) => gate.discontinuity(),
            Self::Keyframe(gate, _) => gate.discontinuity(),
        }
    }
    fn resume(&mut self) {
        match self {
            Self::H264(gate) => gate.resume(),
            Self::Keyframe(gate, _) => gate.resume(),
        }
    }
    /// None drops the unit, Some(None) passes it unchanged, Some(Some) replaces it.
    fn accept(&mut self, data: &[u8]) -> Option<Option<Vec<u8>>> {
        match self {
            Self::H264(gate) => gate.accept(data).map(|out| match out {
                Cow::Owned(restored) => Some(restored),
                Cow::Borrowed(_) => None,
            }),
            Self::Keyframe(gate, _) => gate.accept(data).then_some(None),
        }
    }
}

#[cfg(test)]
#[test]
fn a_live_format_naming_a_codec_switches_the_receive_path_to_it() -> Result<()> {
    let mut media = SessionMedia::for_codec(3, mss_media::VideoCodec::Av1);
    let mut rx = mss_transport::Reassembler::default();
    let mut format = mygs_host::StreamFormat {
        epoch: 4,
        width: 1280,
        height: 720,
        fps: 60,
        codec: Some(mss_media::VideoCodec::Hevc),
        hdr: Some(false),
    };
    assert!(media.apply_stream_format(&mut rx, format, Instant::now())?);
    assert_eq!(media.codec, mss_media::VideoCodec::Hevc);
    assert!(media.ivf.is_none());
    // An older host's event names no codec: it stays.
    (format.epoch, format.codec) = (5, None);
    assert!(media.apply_stream_format(&mut rx, format, Instant::now())?);
    assert_eq!(media.codec, mss_media::VideoCodec::Hevc);
    Ok(())
}
#[test]
fn live_format_linux_switches_media_epoch_without_resetting_input_session() -> Result<()> {
    use mss_transport::{AccessUnitEncoder, MediaFrame, MediaKind};
    let now = Instant::now();
    let idr = [
        0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
    ];
    let mut media =
        SessionMedia::for_codec(3, mss_media::VideoCodec::H264).require_source_timestamps();
    let mut rx = mss_transport::Reassembler::default();
    let mut old_video = AccessUnitEncoder::default();
    let audio = |epoch, frame_id, pts_ns| MediaFrame {
        epoch,
        frame_id,
        pts_ns: Some(pts_ns),
        kind: MediaKind::Audio,
        payload: vec![0; 960],
    };
    for frame in old_video.encode(3, 20_000_000, &idr)? {
        media.accept(frame, now)?;
    }
    media.accept(audio(3, 0, 20_000_000), now)?;
    let [video, audio_before] = media.drain_timed(now)?;
    assert_eq!(video[0].pts_ns, Some(20_000_000));
    assert_eq!(audio_before[0].pts_ns, Some(20_000_000));
    media.accept(audio(3, 2, 30_000_000), now)?;
    let partial = mss_transport::fragment_epoch(MediaKind::Video, 3, 1, &[0; 1500], 1100)?;
    assert!(rx.push(&partial[0], now)?.is_none());
    assert_eq!(rx.pending_frames(), 1);
    let feedback = |frame_id| MediaFrame {
        epoch: 3,
        frame_id,
        pts_ns: None,
        kind: MediaKind::Feedback,
        payload: br#"{"kind":"rumble","strong":0,"weak":0,"duration_ms":100}"#.to_vec(),
    };
    assert!(media.accept(feedback(1), now)?.is_some());
    let format = mygs_host::StreamFormat {
        epoch: 4,
        width: 2560,
        height: 1440,
        fps: 30,
        codec: None,
        hdr: None,
    };
    assert!(media.apply_stream_format(&mut rx, format, now)?);
    assert_eq!(media.input_epoch(), 3);
    assert_eq!(media.epoch(), 4);
    assert_eq!(rx.pending_frames(), 0);
    assert!(media.needs_keyframe());
    let shown = media.stream_format().unwrap();
    assert_eq!((shown.width, shown.height, shown.fps), (2560, 1440, 30));
    assert!(!media.apply_stream_format(&mut rx, format, now)?);
    assert!(media.accept(feedback(1), now)?.is_none());
    assert!(media.accept(feedback(2), now)?.is_some());
    for frame in old_video.encode(3, 21_000_000, &idr)? {
        media.accept(frame, now)?;
    }
    for frame in AccessUnitEncoder::default().encode(4, 1_000_000, &idr)? {
        media.accept(frame, now)?;
    }
    media.accept(audio(4, 0, 2_000_000), now)?;
    let [video, audio_after] = media.drain_timed(now + Duration::from_millis(30))?;
    assert_eq!(video.len(), 1);
    assert_eq!(audio_after.len(), 1);
    let pts = video[0].pts_ns.unwrap();
    assert!(pts >= 25_000_000);
    assert_eq!(audio_after[0].pts_ns, Some(pts + 1_000_000));
    Ok(())
}

impl SessionMedia {
    pub fn new(epoch: u64) -> Self {
        let mut ordered: [OrderedMedia; 2] = Default::default();
        if mss_media::diagnostics::active().is_some() {
            ordered[0].diagnostic_epoch = Some(epoch);
        }
        Self {
            epoch,
            input_epoch: epoch,
            stream_format: None,
            codec: mss_media::VideoCodec::default(),
            ordered,
            delivery: None,
            feedback_id: None,
            motion_id: None,
            fec: Default::default(),
            repairs: 0,
            ivf: None,
            opus: None,
            audio_layout: Default::default(),
            audio_frame_ms: 5,
            next_audio_id: 0,
            require_source_clock: false,
            last_pts: [None, None],
            presentation_offset: 0,
            presentation_end: 0,
            access_units: None,
            audio_delay_samples: 0,
            priming_samples_remaining: 0,
            next_video_id: 0,
            matrix: None,
            late_window: REORDER_DELAY,
            early_loss: false,
            reorder: Default::default(),
            audio_reorder: Default::default(),
            via_udp: false,
            recovery: None,
            ref_invalidation: false,
            lost_from: None,
            lost_reports: 0,
            recovery_point: None,
            audio_diagnostics: mss_media::audio_diagnostics::AudioDiagnostics::new(
                "audio_receiver",
                epoch,
                "raw_pcm",
            ),
        }
    }
    pub fn for_codec(epoch: u64, codec: mss_media::VideoCodec) -> Self {
        let mut receiver = Self::new(epoch);
        receiver.codec = codec;
        receiver.ivf = (codec == mss_media::VideoCodec::Av1).then(mss_media::IvfPlayback::new);
        receiver.recovery = Some(Recovery::for_codec(codec));
        receiver
    }
    pub fn with_late_window(mut self, late_window: Duration) -> Self {
        self.late_window = late_window;
        self
    }
    /// streaming.early_loss: give up on a lost frame when a newer frame arrives.
    pub fn with_early_loss(mut self, early_loss: bool) -> Self {
        self.early_loss = early_loss;
        self
    }

    /// The negotiated layout; set it before the codec, which builds the decoder for it.
    pub fn with_audio_layout(mut self, layout: mss_audio::AudioLayout) -> Self {
        self.audio_layout = layout;
        self
    }
    /// The reply's `audio_frame_ms` (absent is 5); set it before the codec.
    pub fn with_audio_frame(mut self, frame_ms: u8) -> Self {
        self.audio_frame_ms = frame_ms;
        self
    }
    pub fn with_audio_codec(mut self, codec: mss_audio::AudioCodec) -> Result<Self> {
        if let Some(d) = &mut self.audio_diagnostics {
            d.codec = if codec == mss_audio::AudioCodec::Opus {
                "opus"
            } else {
                "raw_pcm"
            };
        }
        let (layout, frame_ms) = (self.audio_layout, self.audio_frame_ms);
        self.opus = (codec == mss_audio::AudioCodec::Opus)
            .then(|| mss_audio::OpusDecoder::for_stream(layout, frame_ms))
            .transpose()?;
        Ok(self)
    }
    pub fn with_audio_delay_samples(mut self, samples: u32) -> Result<Self> {
        anyhow::ensure!(
            samples <= 48000 && (self.opus.is_some() || samples == 0),
            "invalid codec delay metadata"
        );
        self.audio_delay_samples = samples;
        self.priming_samples_remaining = samples;
        Ok(self)
    }
    fn audio_output(&mut self, mut buffer: DecodedBuffer) -> Result<Option<DecodedBuffer>> {
        let frame = self.audio_layout.channels() * 2;
        anyhow::ensure!(
            buffer.payload.len().is_multiple_of(frame),
            "decoded PCM is not sample aligned"
        );
        let available: u32 = (buffer.payload.len() / frame).try_into()?;
        let trim = self.priming_samples_remaining.min(available);
        self.priming_samples_remaining -= trim;
        if trim > 0 {
            buffer.payload.drain(..trim as usize * frame);
        }
        if buffer.payload.is_empty() {
            return Ok(None);
        }
        if let Some(pts) = buffer.pts_ns {
            let delay = i128::from(self.audio_delay_samples) * 1_000_000_000 / 48000;
            let trimmed = i128::from(trim) * 1_000_000_000 / 48000;
            buffer.pts_ns = Some((i128::from(pts) - delay + trimmed).max(0).try_into()?);
        }
        self.validate_timing(1, &buffer)?;
        if let Some(d) = &mut self.audio_diagnostics {
            d.pcm(&buffer.payload);
        }
        Ok(Some(buffer))
    }
    pub fn require_source_timestamps(mut self) -> Self {
        self.require_source_clock = true;
        self.ivf = None; // Common-clock AV1 already carries complete OBU temporal units.
        let mut units = mss_transport::AccessUnitReassembler::default();
        if let Some(observer) = diagnostic_observer() {
            units.observe(observer.clone());
            self.fec.observe(observer);
        }
        self.access_units = Some(units);
        mss_media::diagnostics::event(
            || serde_json::json!({"stage":"receiver_config","epoch":self.epoch,"reorder_ms":self.late_window.as_millis(),"recovery_policy":self.recovery.as_ref().map_or("none",Recovery::policy)}),
            None,
        );
        self
    }
    pub fn accept(
        &mut self,
        frame: mss_transport::MediaFrame,
        now: Instant,
    ) -> Result<Option<TaggedFeedback>> {
        use mss_transport::MediaKind;
        if let Some((epoch, slot, generation)) =
            mss_transport::decode_controller_motion_notice(&frame)
        {
            if epoch != self.input_epoch() || self.motion_id.is_some_and(|id| frame.frame_id <= id)
            {
                return Ok(None);
            }
            self.motion_id = Some(frame.frame_id);
            return Ok(Some((
                slot,
                Some(generation),
                myinput::Feedback::LayoutMotion,
            )));
        }
        if frame.kind == MediaKind::Feedback {
            if frame.epoch != self.input_epoch()
                || self.feedback_id.is_some_and(|id| frame.frame_id <= id)
            {
                return Ok(None);
            }
            let effect: myinput::Feedback = serde_json::from_slice(&frame.payload)?;
            effect.validate()?;
            let tag: FeedbackTag = serde_json::from_slice(&frame.payload)?;
            self.feedback_id = Some(frame.frame_id);
            return Ok(Some((tag.slot, tag.controller_generation, effect)));
        }
        if frame.epoch != self.epoch {
            if frame.kind == MediaKind::Video {
                mss_media::diagnostics::event(
                    || serde_json::json!({"stage":"epoch_rejected","epoch":frame.epoch,"shard_id":frame.frame_id,"pts_ns":frame.pts_ns}),
                    None,
                );
            }
            return Ok(None);
        }
        if let Some(window) = &mut self.delivery {
            window.received(&frame);
        }
        if frame.kind == MediaKind::Video {
            // The plain ID: FEC marker bits come and go with the adaptive ratio.
            self.reorder.arrived(
                mss_transport::fec_source_id(frame.frame_id),
                self.via_udp,
                now,
            );
        } else if frame.kind == MediaKind::Audio {
            self.audio_reorder.arrived(
                mss_transport::fec_source_id(frame.frame_id),
                self.via_udp,
                now,
            );
        }
        let recovered_before = self.fec.recovered_frames();
        let frames = match self.fec.push(frame, now) {
            Ok(frames) => frames,
            Err(error) => {
                mss_media::diagnostics::event(
                    || serde_json::json!({"stage":"fec_invalid","reason":"validation_failed","epoch":self.epoch}),
                    None,
                );
                return Err(error);
            }
        };
        // Repairs come last; a Reed-Solomon block can rebuild several at once.
        let repaired_from = frames.len().saturating_sub(
            usize::try_from(self.fec.recovered_frames() - recovered_before).unwrap_or(usize::MAX),
        );
        for frame in frames[repaired_from..]
            .iter()
            .filter(|frame| frame.kind == MediaKind::Video)
        {
            mss_media::diagnostics::event(
                || serde_json::json!({"stage":"fec_recovered","epoch":frame.epoch,"shard_id":frame.frame_id,"pts_ns":frame.pts_ns}),
                None,
            );
        }
        for (position, frame) in frames.into_iter().enumerate() {
            let repaired = position >= repaired_from;
            if self.require_source_clock
                && matches!(frame.kind, MediaKind::Video | MediaKind::Audio)
            {
                anyhow::ensure!(
                    frame.pts_ns.is_some(),
                    "common-clock media is missing source PTS"
                );
            }
            let frame = if let Some(units) = &mut self.access_units {
                if frame.kind == MediaKind::Video {
                    let outcome = units.push_with_repair(frame, now, repaired);
                    if outcome.is_err() {
                        mss_media::diagnostics::event(
                            || serde_json::json!({"stage":"au_invalid","reason":"validation_failed","epoch":self.epoch}),
                            None,
                        );
                    }
                    let Some(frame) = outcome? else {
                        continue;
                    };
                    frame
                } else {
                    frame
                }
            } else {
                if frame.kind == MediaKind::Video && repaired {
                    self.repairs += 1;
                }
                frame
            };
            if frame.kind == MediaKind::Video {
                mss_media::diagnostics::event(
                    || serde_json::json!({"stage":"reassembled","epoch":frame.epoch,"frame_id":frame.frame_id,"pts_ns":frame.pts_ns}),
                    Some(&frame.payload),
                );
            }
            match frame.kind {
                MediaKind::Video | MediaKind::Audio => {
                    let index = usize::from(frame.kind == MediaKind::Audio);
                    if index == 1
                        && let Some(d) = &mut self.audio_diagnostics
                    {
                        d.received(now);
                    }
                    if self.require_source_clock {
                        anyhow::ensure!(
                            frame.pts_ns.is_some(),
                            "common-clock media packet is missing source PTS"
                        );
                    }
                    if let Some(pts) = frame.pts_ns {
                        anyhow::ensure!(
                            pts <= mss_transport::MAX_PTS_NS,
                            "source timestamp out of range"
                        );
                    }
                    if index == 1 && frame.frame_id < self.ordered[1].next {
                        self.audio_reorder.mark(now);
                    }
                    if index == 0 && frame.frame_id < self.ordered[0].next {
                        self.reorder.mark(now);
                        if let Some(window) = &mut self.delivery {
                            window.late_video();
                        }
                    }
                    self.ordered[index].push_timed(
                        frame.frame_id,
                        frame.pts_ns,
                        frame.payload,
                        now,
                    );
                }
                MediaKind::Control if self.ref_invalidation => {
                    if let Some(point) = mss_transport::decode_frames_lost(&frame.payload) {
                        self.recovery_point = Some(point);
                    }
                }
                _ => {}
            }
        }
        Ok(None)
    }
    /// The reference chain is broken (loss) and frames are gated until a restart picture.
    pub fn needs_keyframe(&self) -> bool {
        self.recovery.as_ref().is_some_and(|r| !r.ready())
    }
    /// The lost units `(first, last)` to report in place of a keyframe request, counted as
    /// one report. None without reference invalidation, when the decoder holds nothing to
    /// resume from, and after three reports without a recovery (then a keyframe is asked).
    pub fn lost_frames(&mut self) -> Option<(u64, u64)> {
        let first = self
            .lost_from
            .filter(|_| self.ref_invalidation && self.lost_reports < 3 && self.needs_keyframe())?;
        self.lost_reports += 1;
        Some((first, self.next_video_id.saturating_sub(1).max(first)))
    }

    /// The player rebuilt its decoder: gate frames until a restart picture, as after loss.
    pub fn decoder_restarted(&mut self) {
        if self.require_source_clock
            && let Some(recovery) = &mut self.recovery
        {
            recovery.discontinuity();
        }
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn input_epoch(&self) -> u64 {
        self.input_epoch
    }
    pub fn stream_format(&self) -> Option<mygs_host::StreamFormat> {
        self.stream_format
    }
    pub fn apply_stream_format(
        &mut self,
        rx: &mut mss_transport::Reassembler,
        format: mygs_host::StreamFormat,
        now: Instant,
    ) -> Result<bool> {
        if format.epoch <= self.epoch {
            return Ok(false);
        }
        anyhow::ensure!(
            self.epoch.checked_add(1) == Some(format.epoch)
                && (64..=8192).contains(&format.width)
                && (64..=8192).contains(&format.height)
                && (1..=240).contains(&format.fps),
            "invalid live stream format"
        );
        let audio = if self.opus.is_some() {
            mss_audio::AudioCodec::Opus
        } else {
            mss_audio::AudioCodec::RawPcm
        };
        let mut next = Self::for_codec(format.epoch, format.codec.unwrap_or(self.codec))
            .with_late_window(self.late_window)
            .with_early_loss(self.early_loss)
            .with_audio_layout(self.audio_layout)
            .with_audio_frame(self.audio_frame_ms)
            .with_audio_codec(audio)?
            .with_audio_delay_samples(self.audio_delay_samples)?;
        if self.require_source_clock {
            next = next.require_source_timestamps();
        }
        next.delivery = self
            .delivery
            .as_ref()
            .map(|_| mss_transport::DeliveryWindow::new(now));
        next.repairs = self.repaired_video_frames();
        next.feedback_id = self.feedback_id;
        next.motion_id = self.motion_id;
        next.input_epoch = self.input_epoch;
        next.stream_format = Some(format);
        // The replacement encoder starts at a new clock origin. Give both
        // tracks the same offset at the end of the last delivered media.
        next.presentation_offset = self.presentation_end;
        next.presentation_end = self.presentation_end;
        next.matrix = self.matrix.take();
        next.reorder = self.reorder.next_epoch();
        next.audio_reorder = self.audio_reorder.next_epoch();
        next.ref_invalidation = self.ref_invalidation;
        *self = next;
        *rx = mss_transport::Reassembler::default();
        if let Some(observer) = diagnostic_observer() {
            rx.observe(observer);
        }
        Ok(true)
    }
    pub fn repaired_video_frames(&self) -> u64 {
        self.repairs
            + self
                .access_units
                .as_ref()
                .map_or(0, mss_transport::AccessUnitReassembler::repaired_frames)
    }

    pub fn recovered_frames(&self) -> u64 {
        self.fec.recovered_frames()
    }
    fn validate_timing(&mut self, index: usize, buffer: &DecodedBuffer) -> Result<()> {
        if self.require_source_clock {
            anyhow::ensure!(
                buffer.pts_ns.is_some(),
                "common-clock output lost source PTS"
            );
        }
        if let Some(pts) = buffer.pts_ns {
            anyhow::ensure!(
                pts <= mss_transport::MAX_PTS_NS
                    && self.last_pts[index].is_none_or(|last| pts >= last),
                "source PTS moved backward or exceeds range"
            );
            self.last_pts[index] = Some(pts);
        }
        Ok(())
    }
    pub fn drain_timed(&mut self, now: Instant) -> Result<[Vec<DecodedBuffer>; 2]> {
        self.fec.expire(now);
        if let Some(units) = &mut self.access_units {
            units.expire(now);
        }
        let mut video = vec![];
        let (early_loss, reordered) = (self.early_loss, self.reorder.recent(now));
        let (fec, units) = (&self.fec, &self.access_units);
        let mut evidence = |missing: std::ops::Range<u64>| mss_transport::LossEvidence {
            early_loss,
            newer_arrived: true,
            reordered,
            // shortcut: only the first 8 missing frames are checked, a longer gap is a burst.
            fec_can_complete: missing.take(8).any(|id| match units {
                Some(units) => units.fec_can_complete(id, fec),
                None => fec
                    .awaiting_parity(mss_transport::MediaKind::Video, id)
                    .is_some(),
            }),
        };
        let ready = self.ordered[0].drain_timed(now, self.late_window, &mut evidence);
        for (id, mut buffer) in ready {
            if let Some(matrix) = &mut self.matrix {
                matrix.ordered(
                    now,
                    buffer.payload.len(),
                    id.saturating_sub(self.next_video_id),
                );
            }
            if let Some(window) = &mut self.delivery {
                let demand = if self.require_source_clock {
                    video_demand::image_bytes(self.codec, &buffer.payload)
                } else {
                    buffer.payload.len()
                };
                window.ordered_video(demand, id.saturating_sub(self.next_video_id));
            }
            let guarded = self.require_source_clock && self.recovery.is_some();
            if id != self.next_video_id {
                mss_media::diagnostics::event(
                    || serde_json::json!({"stage":"decoder_discontinuity","reason":if guarded{"ordered_gap"}else{"ordered_gap_without_recovery_gate"},"epoch":self.epoch,"frame_id":id,"expected_id":self.next_video_id,"pts_ns":buffer.pts_ns}),
                    None,
                );
                if guarded {
                    let recovery = self.recovery.as_mut().unwrap();
                    if recovery.ready() {
                        // Everything before the gap was decoded and is still held.
                        self.lost_from = Some(self.next_video_id);
                        self.lost_reports = 0;
                    }
                    recovery.discontinuity();
                    mss_media::diagnostics::event(
                        || serde_json::json!({"stage":"recovery_reset","reason":"ordered_gap","epoch":self.epoch,"frame_id":id,"expected_id":self.next_video_id,"pts_ns":buffer.pts_ns}),
                        None,
                    );
                }
            }
            self.next_video_id = id.saturating_add(1);
            if let Some(ivf) = &mut self.ivf {
                buffer.payload = ivf.push(&buffer.payload)?;
            }
            self.validate_timing(0, &buffer)?;
            let mut restored_parameters = false;
            if guarded {
                let recovery = self.recovery.as_mut().unwrap();
                // The host named this unit a recovery point for a loss that began at or
                // before ours: it references only units decoded before the gap.
                if !recovery.ready()
                    && let (Some(lost), Some((first, at))) = (self.lost_from, self.recovery_point)
                    && at == id
                    && first <= lost
                {
                    recovery.resume();
                    mss_media::diagnostics::event(
                        || serde_json::json!({"stage":"recovery_accepted","reason":"reference_invalidation","epoch":self.epoch,"frame_id":id,"lost_from":lost,"pts_ns":buffer.pts_ns}),
                        None,
                    );
                }
                let was_ready = recovery.ready();
                let accepted = recovery.accept(&buffer.payload);
                if recovery.ready() {
                    self.lost_from = None;
                    self.recovery_point = None;
                } else if was_ready {
                    // The codec gate refused the unit: the decoder state is unknown.
                    self.lost_from = None;
                }
                match accepted {
                    Some(restored) => {
                        if let Some(payload) = restored {
                            restored_parameters = true;
                            buffer.payload = payload;
                        }
                        if !was_ready {
                            mss_media::diagnostics::event(
                                || serde_json::json!({"stage":"recovery_accepted","reason":"validated_idr","epoch":self.epoch,"frame_id":id,"pts_ns":buffer.pts_ns,"restored_parameters":restored_parameters}),
                                None,
                            );
                        }
                    }
                    None => {
                        if was_ready {
                            mss_media::diagnostics::event(
                                || serde_json::json!({"stage":"recovery_reset","reason":"codec_rejection","epoch":self.epoch,"frame_id":id,"pts_ns":buffer.pts_ns}),
                                None,
                            );
                        }
                        mss_media::diagnostics::event(
                            || serde_json::json!({"stage":"recovery_gated","reason":if was_ready{"codec_rejection"}else{"waiting_valid_idr"},"epoch":self.epoch,"frame_id":id,"pts_ns":buffer.pts_ns}),
                            None,
                        );
                        continue;
                    }
                }
            }
            // Wire bytes remain in reassembled. Only an actual SPS/PPS restoration
            // needs a separate payload archive for truthful decoder-input analysis.
            mss_media::diagnostics::event(
                || serde_json::json!({"stage":"decoder_input","epoch":self.epoch,"frame_id":id,"pts_ns":buffer.pts_ns,"restored_parameters":restored_parameters}),
                restored_parameters.then_some(buffer.payload.as_slice()),
            );
            video.push(buffer);
        }
        let mut audio = vec![];
        // streaming.early_loss: release a gap once the next FEC group arrives (Off: the fixed hold).
        let held = self.ordered[1].held();
        let reordered = self.reorder.recent(now) || self.audio_reorder.recent(now);
        let ready_audio = self.ordered[1].drain_timed(now, REORDER_DELAY, &mut |missing| {
            mss_transport::audio_loss_evidence(missing, &held, now, early_loss, reordered)
        });
        if let Some(d) = &mut self.audio_diagnostics {
            d.ready(ready_audio.len());
        }
        // One packet's time and silence: PCM is always 5 ms, Opus the negotiated length.
        let (frame_ns, frame_bytes) = self
            .opus
            .as_ref()
            .map_or((5_000_000, self.audio_layout.frame_bytes()), |d| {
                (d.frame_ns(), d.frame_bytes())
            });
        for (id, buffer) in ready_audio {
            let lost = id.saturating_sub(self.next_audio_id);
            if let Some(d) = &mut self.audio_diagnostics {
                d.continuity.packet(id, buffer.pts_ns);
                if self.opus.is_some() {
                    d.plc_frames += lost.min(10);
                } else {
                    d.silence_frames += lost.min(10);
                }
                if lost > 10 {
                    d.silence_frames += 1;
                    if self.opus.is_some() {
                        d.codec_resets += 1;
                    }
                }
            }
            for offset in 0..lost.min(10) {
                let pts = buffer
                    .pts_ns
                    .map(|pts| {
                        pts.checked_sub(
                            (lost - offset)
                                .checked_mul(frame_ns)
                                .context("audio timestamp gap overflow")?,
                        )
                        .context("audio loss precedes source clock origin")
                    })
                    .transpose()?;
                let payload = if let Some(decoder) = &mut self.opus {
                    decoder.conceal()?
                } else {
                    vec![0; self.audio_layout.frame_bytes()]
                };
                let concealed = DecodedBuffer {
                    pts_ns: pts,
                    payload,
                };
                if let Some(concealed) = self.audio_output(concealed)? {
                    audio.push(concealed);
                }
            }
            if lost > 10 {
                let pts = buffer
                    .pts_ns
                    .map(|pts| {
                        pts.checked_sub(frame_ns)
                            .context("audio gap precedes source origin")
                    })
                    .transpose()?;
                let silent = DecodedBuffer {
                    pts_ns: pts,
                    payload: vec![0; frame_bytes],
                };
                if let Some(silent) = self.audio_output(silent)? {
                    audio.push(silent);
                }
                if let Some(decoder) = &mut self.opus {
                    decoder.reset()?;
                }
            }
            let payload = if let Some(decoder) = &mut self.opus {
                decoder.decode_pcm(&buffer.payload)?
            } else {
                anyhow::ensure!(
                    buffer.payload.len() == self.audio_layout.frame_bytes(),
                    "raw PCM packet must contain exactly five milliseconds"
                );
                buffer.payload
            };
            let decoded = DecodedBuffer {
                pts_ns: buffer.pts_ns,
                payload,
            };
            if let Some(decoded) = self.audio_output(decoded)? {
                audio.push(decoded);
            }
            self.next_audio_id = id.checked_add(1).context("audio sequence exhausted")?;
        }
        if let Some(d) = &mut self.audio_diagnostics {
            d.decoded_chunks += audio.len() as u64;
            let queue = &self.ordered[1];
            d.report(now, || serde_json::json!({"reorder_pending":queue.pending.len(),"reorder_bytes":queue.bytes,
                "late_packets":queue.late_packets,"duplicate_packets":queue.duplicate_packets,"budget_dropped":queue.budget_dropped,
                "audio_delay_samples":self.audio_delay_samples,"reorder_wait_ms":25,"received_scope":"post_fec_complete_audio_frames",
                "boundary":"session_media_to_player","pcm_scope":"output_after_priming_trim_including_plc_and_gap_silence"}));
        }
        for (track, buffers) in [&mut video, &mut audio].into_iter().enumerate() {
            for buffer in buffers {
                if let Some(pts) = &mut buffer.pts_ns {
                    *pts = pts
                        .checked_add(self.presentation_offset)
                        .filter(|pts| *pts <= mss_transport::MAX_PTS_NS)
                        .context("presentation timestamp out of range")?;
                    let duration = if track == 0 {
                        1
                    } else {
                        (buffer.payload.len() / (self.audio_layout.channels() * 2)) as u64
                            * 1_000_000_000
                            / 48_000
                    };
                    self.presentation_end = self.presentation_end.max(pts.saturating_add(duration));
                }
            }
        }
        Ok([video, audio])
    }
    #[cfg(test)]
    pub fn drain(&mut self, now: Instant) -> Result<[Vec<Vec<u8>>; 2]> {
        let [video, audio] = self.drain_timed(now)?;
        Ok([
            video.into_iter().map(|b| b.payload).collect(),
            audio.into_iter().map(|b| b.payload).collect(),
        ])
    }
}
/// Typed feedback with its controller slot and generation; None is the slot's current one.
pub use mygs_host::controller_relay::TaggedFeedback;
/// An old host sends neither: slot 0, whatever controller is there.
#[derive(serde::Deserialize)]
struct FeedbackTag {
    #[serde(default)]
    slot: u8,
    controller_generation: Option<u64>,
}
#[cfg(test)]
mod epoch_tests {
    use super::*;
    use mss_transport::{MediaFrame, MediaKind};

    #[test]
    fn audio_gap_is_released_at_the_next_fec_group_unless_reordered_or_early_loss_is_off() {
        let now = Instant::now();
        let audio = |id: u64| MediaFrame {
            kind: MediaKind::Audio,
            epoch: 3,
            frame_id: id,
            pts_ns: Some(5_000_000 * (id + 1)),
            payload: vec![id as u8; 960],
        };
        for (early_loss, reordered, released) in [
            (true, false, true),
            (true, true, false),
            (false, false, false),
        ] {
            let mut media = SessionMedia::new(3).with_early_loss(early_loss);
            // Packet 1 is lost; 2 and 3 of its group may still be repaired by parity.
            for id in [0, 2, 3] {
                media.accept(audio(id), now).unwrap();
            }
            assert_eq!(media.drain(now).unwrap()[1].len(), 1);
            media.accept(audio(4), now).unwrap();
            // The first arrival counts as reordering; start from a clean link.
            media.reorder = Default::default();
            media.audio_reorder = Default::default();
            if reordered {
                media.audio_reorder.mark(now);
            }
            // 2, 3, 4 and the concealed 1.
            let out = media.drain(now).unwrap()[1].len();
            assert_eq!(
                out,
                if released { 4 } else { 0 },
                "{early_loss} {reordered}"
            );
            if reordered {
                // About 10 ms more after reordering, still inside the 25 ms hold.
                let later = now + mss_transport::AUDIO_REORDER_GRACE;
                assert_eq!(media.drain(later).unwrap()[1].len(), 4);
            }
        }
    }
    #[test]
    fn late_window_waits_for_a_late_fragment() -> Result<()> {
        let now = Instant::now();
        let late = now + Duration::from_millis(60);
        for late_window_ms in [80, 20] {
            let mut media = SessionMedia::for_codec(8, mss_media::VideoCodec::H264)
                .with_late_window(Duration::from_millis(late_window_ms))
                .require_source_timestamps();
            let mut tx = mss_transport::AccessUnitEncoder::default();
            let idr = [
                0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
            ];
            let delta = [0, 0, 1, 0x41, 0xb8];
            let mut fragmented = delta.to_vec();
            fragmented.resize(1000, 0x80);
            for shard in tx.encode(8, 1, &idr)? {
                media.accept(shard, now)?;
            }
            assert_eq!(media.drain_timed(now)?[0].len(), 1);
            let mut shards = tx.encode(8, 2, &fragmented)?;
            assert_eq!(shards.len(), 2);
            let missing = shards.pop().unwrap();
            for shard in shards.into_iter().chain(tx.encode(8, 3, &delta)?) {
                media.accept(shard, now)?;
            }
            assert!(media.drain_timed(now)?[0].is_empty());
            assert!(media.drain_timed(late)?[0].is_empty());
            assert_eq!(media.needs_keyframe(), late_window_ms == 20);
            media.accept(missing, late)?;
            let [video, _] = media.drain_timed(late)?;
            if late_window_ms == 80 {
                assert_eq!(
                    video.iter().map(|buffer| buffer.pts_ns).collect::<Vec<_>>(),
                    [Some(2), Some(3)]
                );
                assert!(!media.needs_keyframe());
            } else {
                assert!(video.is_empty());
                assert!(media.needs_keyframe());
            }
        }
        Ok(())
    }

    const IDR: [u8; 19] = [
        0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
    ];
    const DELTA: [u8; 5] = [0, 0, 1, 0x41, 0xb8];

    /// A common-clock H264 receiver with an 80 ms late window that has played one IDR,
    /// and the host side that sends each access unit as shards followed by their parity.
    struct EarlyLossLink {
        media: SessionMedia,
        units: mss_transport::AccessUnitEncoder,
        fec: mss_transport::FecEncoder,
        now: Instant,
    }
    impl EarlyLossLink {
        fn new(early_loss: bool) -> Result<Self> {
            let mut link = Self {
                media: SessionMedia::for_codec(8, mss_media::VideoCodec::H264)
                    .with_late_window(Duration::from_millis(80))
                    .with_early_loss(early_loss)
                    .require_source_timestamps(),
                units: Default::default(),
                fec: Default::default(),
                now: Instant::now(),
            };
            for frame in link.unit(1, &IDR)? {
                link.media.accept(frame, link.now)?;
            }
            assert_eq!(link.played(0)?, [Some(1)]);
            // Past the careful start of a stream, with every shard in order so far.
            link.now += mss_transport::REORDER_MEMORY;
            Ok(link)
        }
        fn unit(&mut self, pts: u64, payload: &[u8]) -> Result<Vec<MediaFrame>> {
            let mut frames = vec![];
            for shard in self.units.encode(8, pts, payload)? {
                frames.extend(self.fec.push(shard)?);
            }
            frames.extend(self.fec.flush()?);
            Ok(frames)
        }
        /// A delta unit of `shards` shards and one parity frame.
        fn delta(&mut self, pts: u64, shards: usize) -> Result<Vec<MediaFrame>> {
            let mut payload = DELTA.to_vec();
            payload.resize(900 * (shards - 1) + 100, 0x80);
            let frames = self.unit(pts, &payload)?;
            assert_eq!(frames.len(), shards + 1);
            Ok(frames)
        }
        fn accept(&mut self, frames: impl IntoIterator<Item = MediaFrame>, ms: u64) -> Result<()> {
            for frame in frames {
                self.media
                    .accept(frame, self.now + Duration::from_millis(ms))?;
            }
            Ok(())
        }
        fn played(&mut self, ms: u64) -> Result<Vec<Option<u64>>> {
            let [video, _] = self
                .media
                .drain_timed(self.now + Duration::from_millis(ms))?;
            Ok(video.iter().map(|buffer| buffer.pts_ns).collect())
        }
    }

    #[test]
    fn early_loss_gives_up_on_a_lost_frame_when_a_newer_frame_arrives() -> Result<()> {
        // Every packet of the frame is lost.
        let mut link = EarlyLossLink::new(true)?;
        link.delta(2, 1)?;
        let newer = link.delta(3, 1)?;
        link.accept(newer, 0)?;
        assert!(link.played(0)?.is_empty());
        assert!(link.media.needs_keyframe());

        // Two shards of one FEC group are lost: its parity arrived and cannot repair it.
        let mut link = EarlyLossLink::new(true)?;
        let partial = link.delta(2, 3)?;
        let newer = link.delta(3, 1)?;
        link.accept(partial.into_iter().skip(2).chain(newer), 0)?;
        assert!(link.played(0)?.is_empty());
        assert!(link.media.needs_keyframe());
        Ok(())
    }

    #[test]
    fn early_loss_off_keeps_the_fixed_late_window() -> Result<()> {
        let mut link = EarlyLossLink::new(false)?;
        link.delta(2, 1)?;
        let newer = link.delta(3, 1)?;
        link.accept(newer, 0)?;
        assert!(link.played(79)?.is_empty());
        assert!(!link.media.needs_keyframe());
        assert!(link.played(80)?.is_empty());
        assert!(link.media.needs_keyframe());
        Ok(())
    }

    #[test]
    fn early_loss_waits_for_a_frame_fec_can_still_complete() -> Result<()> {
        let mut link = EarlyLossLink::new(true)?;
        let mut repairable = link.delta(2, 2)?;
        let parity = repairable.pop().unwrap();
        repairable.pop();
        let newer = link.delta(3, 1)?;
        link.accept(repairable.into_iter().chain(newer), 0)?;
        assert!(link.played(10)?.is_empty());
        assert!(!link.media.needs_keyframe());
        link.accept([parity], 20)?;
        assert_eq!(link.played(20)?, [Some(2), Some(3)]);
        assert!(!link.media.needs_keyframe());
        Ok(())
    }

    #[test]
    fn reed_solomon_rebuilds_two_lost_shards_of_one_frame_while_early_loss_waits() -> Result<()> {
        let mut link = EarlyLossLink::new(true)?;
        link.fec = mss_transport::FecEncoder::reed_solomon(4);
        let mut payload = DELTA.to_vec();
        payload.resize(920 * 7 + 100, 0x80);
        // Eight shards and two parity frames; two shards in a row are lost, which one XOR
        // group could not repair.
        let mut frame = link.unit(2, &payload)?;
        assert_eq!(frame.len(), 10);
        let parity = frame.split_off(8);
        frame.drain(2..4);
        let newer = link.delta(3, 1)?;
        link.accept(frame.into_iter().chain(newer), 0)?;
        assert!(link.played(10)?.is_empty());
        assert!(!link.media.needs_keyframe());
        link.accept(parity, 20)?;
        assert_eq!(link.played(20)?, [Some(2), Some(3)]);
        assert_eq!(link.media.recovered_frames(), 2);
        assert!(!link.media.needs_keyframe());
        Ok(())
    }

    #[test]
    fn early_loss_keeps_the_late_window_after_out_of_order_arrival() -> Result<()> {
        let mut link = EarlyLossLink::new(true)?;
        let mut swapped = link.delta(2, 2)?;
        swapped.swap(0, 1);
        link.accept(swapped, 0)?;
        assert_eq!(link.played(0)?, [Some(2)]);
        // The link reorders, so a missing frame may only be late.
        let late = link.delta(3, 1)?;
        let newer = link.delta(4, 1)?;
        link.accept(newer, 5)?;
        assert!(link.played(5)?.is_empty());
        assert!(!link.media.needs_keyframe());
        link.accept(late, 60)?;
        assert_eq!(link.played(60)?, [Some(3), Some(4)]);
        assert!(!link.media.needs_keyframe());
        // The memory of reordering runs out and loss is declared early again.
        let quiet = 60 + mss_transport::REORDER_MEMORY.as_millis() as u64;
        link.delta(5, 1)?;
        let newer = link.delta(6, 1)?;
        link.accept(newer, quiet)?;
        assert!(link.played(quiet)?.is_empty());
        assert!(link.media.needs_keyframe());
        Ok(())
    }

    #[test]
    fn delivery_feedback_counts_ordered_video_late_frames_and_skips_for_current_epoch() -> Result<()>
    {
        let now = Instant::now();
        let mut media = SessionMedia::new(8);
        media.delivery = Some(mss_transport::DeliveryWindow::new(now));
        let video = |epoch, id| MediaFrame {
            epoch,
            frame_id: id,
            kind: MediaKind::Video,
            pts_ns: None,
            payload: vec![0; 200],
        };
        media.accept(video(7, 0), now)?;
        media.accept(video(8, 0), now)?;
        media.accept(video(8, 2), now)?;
        media.drain(now + Duration::from_millis(80))?;
        media.accept(video(8, 1), now + Duration::from_millis(85))?;
        let window = media.delivery.as_mut().unwrap();
        assert!(window.take_due(now + Duration::from_millis(900)).is_none());
        let report = window.take_due(now + Duration::from_secs(1)).unwrap();
        assert_eq!(
            (
                report.received_bytes,
                report.video_bytes,
                report.skipped_frames,
                report.late_frames
            ),
            (600, 400, 1, 1)
        );
        assert_eq!(
            window
                .take_due(now + Duration::from_secs(2))
                .unwrap()
                .received_bytes,
            0
        );
        Ok(())
    }

    #[test]
    fn quiet_hevc_cbr_keeps_wire_goodput_and_decoder_padding_out_of_image_demand() -> Result<()> {
        let now = Instant::now();
        let mut media =
            SessionMedia::for_codec(8, mss_media::VideoCodec::Hevc).require_source_timestamps();
        media.delivery = Some(mss_transport::DeliveryWindow::new(now));
        let mut tx = mss_transport::AccessUnitEncoder::default();
        // VPS, SPS, PPS and an IDR slice: a restart picture passes the HEVC loss gate.
        let picture = [
            0, 0, 0, 1, 0x40, 0x01, 0xaa, 0, 0, 0, 1, 0x42, 0x01, 0xaa, 0, 0, 0, 1, 0x44, 0x01,
            0xaa, 0, 0, 0, 1, 0x26, 0x01, 0x80,
        ];
        let mut padded = picture.to_vec();
        padded.resize(41_664, 0); // observed Intel HEVC CBR frame size at 20 Mbps
        let mut wire_bytes = 0;
        for shard in tx.encode(8, 100, &padded)? {
            wire_bytes += shard.payload.len() as u32;
            media.accept(shard, now)?;
        }
        let [video, _] = media.drain_timed(now)?;
        assert_eq!(video[0].payload, padded);
        let report = media
            .delivery
            .as_mut()
            .unwrap()
            .take_due(now + Duration::from_secs(1))
            .unwrap();
        assert_eq!(report.received_bytes, wire_bytes);
        assert_eq!(report.video_bytes as usize, picture.len());
        Ok(())
    }

    #[test]
    fn a_receiver_that_predates_notices_drops_the_udp_blocked_notice() {
        let now = Instant::now();
        let mut rx = SessionMedia::new(2);
        let mut assembly = mss_transport::Reassembler::default();
        let notice = assembly
            .push(&mss_transport::udp_blocked_notice(0).unwrap(), now)
            .unwrap()
            .unwrap();
        // The path every receiver had before notices: SessionMedia ignores it.
        assert!(rx.accept(notice, now).unwrap().is_none());
        assert!(rx.drain(now).unwrap().iter().all(Vec::is_empty));
        rx.accept(
            MediaFrame {
                pts_ns: None,
                epoch: 2,
                kind: MediaKind::Video,
                frame_id: 0,
                payload: b"current".to_vec(),
            },
            now,
        )
        .unwrap();
        assert_eq!(rx.drain(now).unwrap()[0], vec![b"current".to_vec()]);
    }

    #[test]
    fn controller_motion_lease_is_scoped_to_the_input_epoch_and_keeps_feedback_order() {
        let now = Instant::now();
        let mut rx = SessionMedia::new(2);
        let lease = |epoch| {
            let packets = mss_transport::controller_motion_notice(epoch, 4, 1, 3, 1200).unwrap();
            mss_transport::Reassembler::default()
                .push(&packets[0], now)
                .unwrap()
                .unwrap()
        };
        assert_eq!(rx.accept(lease(1), now).unwrap(), None);
        assert_eq!(
            rx.accept(lease(2), now).unwrap(),
            Some((1, Some(3), myinput::Feedback::LayoutMotion)),
        );
        assert_eq!(rx.accept(lease(2), now).unwrap(), None);
        let rumble = MediaFrame {
            pts_ns: None,
            epoch: 2,
            kind: MediaKind::Feedback,
            frame_id: 3,
            payload: br#"{"kind":"rumble","strong":1,"weak":0,"duration_ms":10}"#.to_vec(),
        };
        assert!(rx.accept(rumble, now).unwrap().is_some());
    }

    #[test]
    fn old_media_and_motor_feedback_cannot_cross_attachment_generation() {
        let now = Instant::now();
        let mut rx = SessionMedia::new(2);
        let frame = |epoch, kind, id, payload| MediaFrame {
            pts_ns: None,
            epoch,
            kind,
            frame_id: id,
            payload,
        };
        rx.accept(frame(1, MediaKind::Video, 0, b"old video".to_vec()), now)
            .unwrap();
        rx.accept(frame(1, MediaKind::Audio, 0, b"old audio".to_vec()), now)
            .unwrap();
        let feedback = serde_json::to_vec(&myinput::Feedback::Rumble {
            strong: 65535,
            weak: 0,
            duration_ms: 100,
        })
        .unwrap();
        assert!(
            rx.accept(frame(1, MediaKind::Feedback, 999, feedback.clone()), now)
                .unwrap()
                .is_none()
        );
        assert!(rx.drain(now).unwrap().iter().all(Vec::is_empty));
        rx.accept(frame(2, MediaKind::Video, 0, b"current".to_vec()), now)
            .unwrap();
        assert_eq!(rx.drain(now).unwrap()[0], vec![b"current".to_vec()]);
        assert!(
            rx.accept(frame(2, MediaKind::Feedback, 0, feedback.clone()), now)
                .unwrap()
                .is_some()
        );
        assert!(
            rx.accept(frame(2, MediaKind::Feedback, 0, feedback.clone()), now)
                .unwrap()
                .is_none()
        );
        assert!(
            rx.accept(frame(1, MediaKind::Feedback, 1000, feedback.clone()), now)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            rx.accept(frame(2, MediaKind::Feedback, 1, feedback), now)
                .unwrap()
                .map(|(slot, generation, _)| (slot, generation)),
            Some((0, None)),
            "an old host's feedback is slot 0, current generation"
        );
        let mut tagged = serde_json::to_value(myinput::Feedback::Light { rgb: [1, 2, 3] }).unwrap();
        tagged["slot"] = 2.into();
        tagged["controller_generation"] = 5.into();
        tagged["session_id"] = "s".into();
        let tagged = serde_json::to_vec(&tagged).unwrap();
        assert_eq!(
            rx.accept(frame(2, MediaKind::Feedback, 2, tagged), now)
                .unwrap(),
            Some((2, Some(5), myinput::Feedback::Light { rgb: [1, 2, 3] }))
        );
    }
}

pub fn requested_codec(name: &str) -> Result<mss_media::VideoCodec> {
    match name {
        "h264" => Ok(mss_media::VideoCodec::H264),
        "hevc" => Ok(mss_media::VideoCodec::Hevc),
        "av1" => Ok(mss_media::VideoCodec::Av1),
        _ => anyhow::bail!("--codec must be h264, hevc or av1"),
    }
}
pub fn decoder_list_supports(list: &str, codec: mss_media::VideoCodec) -> bool {
    let names: &[&str] = match codec {
        mss_media::VideoCodec::H264 => &["h264"],
        mss_media::VideoCodec::Hevc => &["hevc"],
        mss_media::VideoCodec::Av1 => &["av1", "libdav1d", "libaom-av1"],
    };
    list.lines().any(|line| {
        let mut columns = line.split_whitespace();
        columns.next().is_some_and(|flags| flags.starts_with('V'))
            && columns.next().is_some_and(|name| names.contains(&name))
    })
}
pub async fn explicit_codec_capabilities(name: &str) -> Result<mygs_host::ClientCapabilities> {
    use anyhow::{Context, ensure};
    use tokio::io::AsyncReadExt;
    let codec = requested_codec(name)?;
    let mut process = tokio::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-decoders"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut output = process
        .stdout
        .take()
        .context("decoder probe stdout unavailable")?
        .take(1024 * 1024 + 1);
    let listing = tokio::time::timeout(Duration::from_secs(5), async {
        let mut bytes = vec![];
        output.read_to_end(&mut bytes).await?;
        ensure!(bytes.len() <= 1024 * 1024, "decoder listing exceeds budget");
        ensure!(process.wait().await?.success(), "decoder probe failed");
        Ok::<_, anyhow::Error>(String::from_utf8(bytes)?)
    })
    .await
    .context("decoder probe timeout")??;
    ensure!(
        decoder_list_supports(&listing, codec),
        "requested codec decoder is not installed"
    );
    Ok(mygs_host::ClientCapabilities {
        codecs: vec![codec],
        ..Default::default()
    })
}
#[cfg(test)]
mod codec_tests {
    use super::*;
    #[test]
    fn codec_probe_requires_actual_decoder_name_not_description_substring() {
        let listing = " VFS..D h264 H.264 video\n V....D libdav1d dav1d AV1\n V....D vp9 fake hevc description\n";
        assert!(decoder_list_supports(listing, mss_media::VideoCodec::H264));
        assert!(decoder_list_supports(listing, mss_media::VideoCodec::Av1));
        assert!(!decoder_list_supports(listing, mss_media::VideoCodec::Hevc));
        assert!(requested_codec("h264;id").is_err());
    }
}
#[cfg(test)]
mod recovery_tests {
    use super::*;
    use mss_transport::{FecEncoder, MediaFrame, MediaKind};
    #[test]
    fn fec_recovers_gap_and_wrong_epoch_parity_never_touches_decoder() {
        let now = Instant::now();
        let mut rx = SessionMedia::new(7);
        let mut encoder = FecEncoder::default();
        let mut encoded = vec![];
        for id in 0..4 {
            encoded.extend(
                encoder
                    .push(MediaFrame {
                        pts_ns: None,
                        kind: MediaKind::Video,
                        epoch: 7,
                        frame_id: id,
                        payload: vec![b'a' + id as u8],
                    })
                    .unwrap(),
            );
        }
        // Malformed parity would error if it reached the decoder. The epoch gate must reject it first.
        assert!(
            rx.accept(
                MediaFrame {
                    pts_ns: None,
                    kind: MediaKind::Parity,
                    epoch: 6,
                    frame_id: 1,
                    payload: vec![]
                },
                now
            )
            .unwrap()
            .is_none()
        );
        for frame in encoded {
            if frame.kind != MediaKind::Video || frame.frame_id != 1 {
                rx.accept(frame, now).unwrap();
            }
        }
        assert_eq!(rx.drain(now).unwrap()[0].concat(), b"abcd");
    }
    #[tokio::test]
    #[ignore = "requires system ffmpeg software AV1 encoder/decoder; bounded synthetic media only"]
    async fn access_unit_transport_loss_does_not_shift_real_av1_decoder_framing() {
        use mss_media::*;
        use tokio::io::AsyncWriteExt;
        let cfg = VideoConfig {
            width: 160,
            height: 96,
            fps: 10,
            bitrate_kbps: 500,
            encoder: Encoder::Software,
            codec: VideoCodec::Av1,
            container: VideoContainer::Ivf,
            ..Default::default()
        };
        let mut plan = build_video_plan(&VideoSource::TestPattern, &cfg, Some(6)).unwrap();
        let g = plan.args.iter().position(|arg| arg == "-g").unwrap();
        plan.args[g + 1] = "1".into();
        let encoded = plan.command().unwrap().output().unwrap();
        assert!(
            encoded.status.success(),
            "{}",
            String::from_utf8_lossy(&encoded.stderr)
        );
        let now = Instant::now();
        let mut receiver = SessionMedia::for_codec(9, VideoCodec::Av1);
        let mut reader = IvfReader::new(std::io::Cursor::new(encoded.stdout));
        let mut reassembler = mss_transport::Reassembler::default();
        let mut id = 0;
        while let Some(payload) = reader.next_access_unit().await.unwrap() {
            if id != 2 {
                for packet in
                    mss_transport::fragment_epoch(MediaKind::Video, 9, id, &payload, 1200).unwrap()
                {
                    if let Some(frame) = reassembler.push(&packet, now).unwrap() {
                        receiver.accept(frame, now).unwrap();
                    }
                }
            }
            id += 1;
        }
        assert_eq!(id, 6);
        let repaired = receiver.drain(now + Duration::from_millis(30)).unwrap()[0].concat();
        let mut decoder = tokio::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                "pipe:0",
                "-fps_mode",
                "passthrough",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "pipe:1",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut input = decoder.stdin.take().unwrap();
        let writing = tokio::spawn(async move {
            input.write_all(&repaired).await.unwrap();
        });
        let decoded = tokio::time::timeout(Duration::from_secs(10), decoder.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        writing.await.unwrap();
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        assert_eq!(decoded.stdout.len(), 160 * 96 * 3 * 5);
    }
}
#[cfg(test)]
mod audio_tests {
    use super::*;
    use mss_audio::{AudioCodec, OpusEncoder};
    use mss_transport::{FecEncoder, MediaFrame, MediaKind};
    #[test]
    fn ten_ms_opus_decodes_and_conceals_a_gap_in_ten_ms_steps() {
        let now = Instant::now();
        let mut encoder =
            OpusEncoder::for_stream(mss_audio::AudioLayout::Stereo, 10, false).unwrap();
        let payload = encoder.encode_pcm(&vec![0; 1920]).unwrap();
        let mut receiver = SessionMedia::new(5)
            .with_audio_frame(10)
            .with_audio_codec(AudioCodec::Opus)
            .unwrap();
        let packet = |id: u64| MediaFrame {
            pts_ns: Some(1_000_000_000 + id * 10_000_000),
            kind: MediaKind::Audio,
            epoch: 5,
            frame_id: id,
            payload: payload.clone(),
        };
        receiver.accept(packet(0), now).unwrap();
        receiver.accept(packet(2), now).unwrap();
        let [_, audio] = receiver
            .drain_timed(now + Duration::from_millis(30))
            .unwrap();
        assert_eq!(
            audio
                .iter()
                .map(|b| (b.pts_ns, b.payload.len()))
                .collect::<Vec<_>>(),
            [1_000_000_000, 1_010_000_000, 1_020_000_000].map(|pts| (Some(pts), 1920))
        );
    }
    #[test]
    fn video_plays_with_no_audio_at_all() {
        // An audio-off stream: the host sends video only and nothing waits for audio.
        let now = Instant::now();
        let mut receiver = SessionMedia::new(5)
            .with_audio_codec(AudioCodec::Opus)
            .unwrap();
        receiver
            .accept(
                MediaFrame {
                    pts_ns: None,
                    kind: MediaKind::Video,
                    epoch: 5,
                    frame_id: 0,
                    payload: b"video".to_vec(),
                },
                now,
            )
            .unwrap();
        let [video, audio] = receiver.drain(now).unwrap();
        assert_eq!((video.len(), audio.len()), (1, 0));
    }
    #[test]
    fn opus_jitter_gap_uses_bounded_plc_and_resets_after_long_silence() {
        let now = Instant::now();
        let mut encoder = OpusEncoder::new().unwrap();
        let payload = encoder.encode_pcm(&vec![0; 960]).unwrap();
        let mut receiver = SessionMedia::new(5)
            .with_audio_codec(AudioCodec::Opus)
            .unwrap();
        let packet = |id, payload| MediaFrame {
            pts_ns: None,
            kind: MediaKind::Audio,
            epoch: 5,
            frame_id: id,
            payload,
        };
        receiver.accept(packet(0, payload.clone()), now).unwrap();
        assert_eq!(receiver.drain(now).unwrap()[1].concat().len(), 960);
        receiver.accept(packet(2, payload.clone()), now).unwrap();
        assert!(receiver.drain(now).unwrap()[1].is_empty());
        let ready = receiver.drain(now + Duration::from_millis(26)).unwrap();
        assert_eq!(ready[1].len(), 2);
        assert!(ready[1].iter().all(|pcm| pcm.len() == 960));
        receiver.accept(packet(200, payload), now).unwrap();
        assert_eq!(
            receiver.drain(now + Duration::from_millis(26)).unwrap()[1].len(),
            12,
            "large gaps must allocate only10PLC+silence+current"
        );
    }
    #[test]
    fn fec_recovered_opus_packet_does_not_generate_extra_concealment() {
        let now = Instant::now();
        let mut opus = OpusEncoder::new().unwrap();
        let mut fec = FecEncoder::default();
        let mut receiver = SessionMedia::new(5)
            .with_audio_codec(AudioCodec::Opus)
            .unwrap();
        for id in 0..4 {
            for frame in fec
                .push(MediaFrame {
                    pts_ns: None,
                    kind: MediaKind::Audio,
                    epoch: 5,
                    frame_id: id,
                    payload: opus.encode_pcm(&vec![0; 960]).unwrap(),
                })
                .unwrap()
            {
                if frame.kind != MediaKind::Audio || frame.frame_id != 1 {
                    receiver.accept(frame, now).unwrap();
                }
            }
        }
        let ready = receiver.drain(now).unwrap();
        assert_eq!(ready[1].len(), 4);
        assert_eq!(receiver.recovered_frames(), 1);
    }
    #[test]
    fn surround_packets_recover_reorder_and_conceal_at_their_own_frame_size() {
        use mss_audio::AudioLayout;
        for layout in [AudioLayout::Surround51, AudioLayout::Surround71] {
            let now = Instant::now();
            let bytes = layout.frame_bytes();
            let mut opus = OpusEncoder::for_layout(layout).unwrap();
            let mut fec = FecEncoder::default();
            let mut receiver = SessionMedia::new(5)
                .with_audio_layout(layout)
                .with_audio_codec(AudioCodec::Opus)
                .unwrap();
            let mut sent = Vec::new();
            for id in 0..8 {
                let payload = opus.encode_pcm(&vec![0; bytes]).unwrap();
                // One datagram each: far below the parity shard limit.
                assert!(payload.len() < mss_transport::FEC_MAX_SHARD / 2);
                sent.extend(
                    fec.push(MediaFrame {
                        pts_ns: None,
                        kind: MediaKind::Audio,
                        epoch: 5,
                        frame_id: id,
                        payload,
                    })
                    .unwrap(),
                );
            }
            // Frame 1 is lost and repaired by parity; the first group arrives backwards.
            sent.retain(|f| f.kind != MediaKind::Audio || f.frame_id != 1);
            let first = sent
                .iter()
                .position(|f| f.kind == MediaKind::Audio && f.frame_id == 4)
                .unwrap();
            sent[..first].reverse();
            // Frame 6 is lost for good: the second group's parity never arrives.
            let lost = sent.split_off(first + 2);
            for frame in sent {
                receiver.accept(frame, now).unwrap();
            }
            for frame in lost {
                if frame.kind == MediaKind::Audio && frame.frame_id == 7 {
                    receiver.accept(frame, now).unwrap();
                }
            }
            let ready = receiver.drain(now + Duration::from_millis(26)).unwrap();
            assert_eq!(receiver.recovered_frames(), 1, "{layout:?}");
            assert_eq!(ready[1].len(), 8, "{layout:?}");
            assert!(ready[1].iter().all(|pcm| pcm.len() == bytes), "{layout:?}");
        }
    }
}
#[cfg(test)]
mod source_clock_tests {
    use super::*;
    use mss_transport::{AccessUnitEncoder, FecEncoder, MediaFrame, MediaKind};
    #[test]
    fn preserves_shared_origin_and_fec_recovered_audio_pts_without_arrival_substitution() {
        let now = Instant::now();
        let mut receiver = SessionMedia::new(11).require_source_timestamps();
        let mut fec = FecEncoder::default();
        for id in 0..4 {
            let frame = MediaFrame {
                kind: MediaKind::Audio,
                epoch: 11,
                frame_id: id,
                pts_ns: Some(1_000_000_000 + id * 5_000_000),
                payload: vec![id as u8; 960],
            };
            for frame in fec.push(frame).unwrap() {
                if frame.kind != MediaKind::Audio || frame.frame_id != 1 {
                    receiver.accept(frame, now).unwrap();
                }
            }
        }
        let mut video = AccessUnitEncoder::default();
        for frame in video
            .encode(11, 1_025_000_000, b"independent AnnexB AU")
            .unwrap()
        {
            receiver.accept(frame, now).unwrap();
        }
        let [video, audio] = receiver.drain_timed(now + Duration::from_secs(2)).unwrap();
        assert_eq!(video[0].pts_ns, Some(1_025_000_000));
        assert_eq!(
            audio.iter().map(|b| b.pts_ns).collect::<Vec<_>>(),
            vec![
                Some(1_000_000_000),
                Some(1_005_000_000),
                Some(1_010_000_000),
                Some(1_015_000_000)
            ]
        );
        assert_eq!(receiver.recovered_frames(), 1);
    }
    #[test]
    fn rejects_missing_source_pts_but_drops_wrong_epoch_before_clock_validation() {
        let now = Instant::now();
        let mut receiver = SessionMedia::new(11).require_source_timestamps();
        let frame = |epoch| MediaFrame {
            kind: MediaKind::Audio,
            epoch,
            frame_id: 0,
            pts_ns: None,
            payload: vec![0; 960],
        };
        assert!(receiver.accept(frame(10), now).unwrap().is_none());
        assert!(receiver.accept(frame(11), now).is_err());
    }
    #[test]
    fn plc_timestamps_follow_source_sample_positions() {
        let now = Instant::now();
        let mut receiver = SessionMedia::new(11).require_source_timestamps();
        for (id, pts) in [(0, 100_000_000), (2, 110_000_000)] {
            receiver
                .accept(
                    MediaFrame {
                        kind: MediaKind::Audio,
                        epoch: 11,
                        frame_id: id,
                        pts_ns: Some(pts),
                        payload: vec![0; 960],
                    },
                    now,
                )
                .unwrap();
        }
        let [_, audio] = receiver
            .drain_timed(now + Duration::from_millis(30))
            .unwrap();
        assert_eq!(
            audio.iter().map(|b| b.pts_ns).collect::<Vec<_>>(),
            vec![Some(100_000_000), Some(105_000_000), Some(110_000_000)]
        );
    }
}
#[cfg(test)]
mod codec_clock_tests {
    use super::*;
    use mss_transport::{MediaFrame, MediaKind};
    #[test]
    fn opus_priming_uses_reported_codec_delay_and_preserves_source_origin() {
        let mut encoder = mss_audio::OpusEncoder::new().unwrap();
        let delay = encoder.lookahead_samples().unwrap();
        assert_eq!(delay, 120);
        let mut receiver = SessionMedia::new(12)
            .with_audio_codec(mss_audio::AudioCodec::Opus)
            .unwrap()
            .with_audio_delay_samples(delay)
            .unwrap()
            .require_source_timestamps();
        let now = Instant::now();
        for (id, pts) in [(0, 50_000_000), (1, 55_000_000)] {
            receiver
                .accept(
                    MediaFrame {
                        kind: MediaKind::Audio,
                        epoch: 12,
                        frame_id: id,
                        pts_ns: Some(pts),
                        payload: encoder.encode_pcm(&vec![0; 960]).unwrap(),
                    },
                    now,
                )
                .unwrap();
        }
        let [_, audio] = receiver.drain_timed(now).unwrap();
        assert_eq!(audio[0].pts_ns, Some(50_000_000));
        assert_eq!(audio[0].payload.len(), 480);
        assert_eq!(audio[1].pts_ns, Some(52_500_000));
        assert_eq!(audio[1].payload.len(), 960);
        assert!(SessionMedia::new(12).with_audio_delay_samples(1).is_err());
    }
}

#[cfg(test)]
mod window_scope_tests;

#[cfg(test)]
mod video_diagnostic_tests;

#[cfg(test)]
mod ingress_tests;

#[cfg(test)]
mod h264_recovery_tests;
#[cfg(test)]
mod keyframe_recovery_tests;

pub mod stream_stats;

/// Say `group.hello` (no group: the host's worker is the one that syncs) and read the member's
/// verdict. A `removed` refusal is [`mss_transport::Revoked`], so the exit code says it.
pub async fn greet(connection: &mss_transport::quinn::Connection) -> Result<()> {
    let verdict = mygs_host::group::link::greet(connection).await?;
    match verdict.reason.as_deref() {
        _ if verdict.ok => Ok(()),
        Some(mygs_store_contract::codes::REMOVED) => Err(mss_transport::Revoked.into()),
        reason => anyhow::bail!(
            "the device refused this device: {}",
            reason.unwrap_or_default()
        ),
    }
}
