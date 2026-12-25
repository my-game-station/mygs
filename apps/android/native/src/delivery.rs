//! Bounded replay rejection/reordering and control-priority delivery queues.
use crate::drop_log::{DropCause, DropLog};
use mss_transport::{GapVerdict, LossEvidence, MediaFrame, gap_verdict};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Condvar, LockResult, Mutex, MutexGuard},
    time::{Duration, Instant},
};
pub const VIDEO_WINDOW: Duration = Duration::from_millis(80);
pub const VIDEO_FRAMES: usize = 16;
/// The adaptive late window's ceiling: the Smoothest Latency choice's window.
pub const LATE_WINDOW_CAP: Duration = Duration::from_millis(120);
/// Added to a late frame's observed lateness when the window grows.
const LATE_STEP: Duration = Duration::from_millis(10);
/// The window lowers by `LATE_DECAY` after `LATE_QUIET` without a late frame.
const LATE_DECAY: Duration = Duration::from_millis(5);
const LATE_QUIET: Duration = Duration::from_secs(20);
const BYTES: usize = 8 * 1024 * 1024;
pub struct Delivery {
    pub frame: MediaFrame,
    pub skipped: u64,
}
pub struct OrderedMedia {
    wait: Duration,
    /// The Latency choice's window: the adaptive window never goes below it.
    floor: Duration,
    /// Equal to `floor` unless [`OrderedMedia::adaptive`].
    cap: Duration,
    /// The ids last given up, by the window or early loss, with when their wait began.
    given_up: Option<(std::ops::Range<u64>, Instant)>,
    /// The last late frame or decay step, for the next decay.
    quiet_since: Option<Instant>,
    window_changed: bool,
    frames: usize,
    next: u64,
    pending: BTreeMap<u64, (Instant, MediaFrame)>,
    bytes: usize,
    ended: bool,
    skipped: u64,
    late_frames: usize,
    /// When a frame last arrived within `frames` of the newest held frame (or `next`).
    near_at: Option<Instant>,
    /// The last distant id refused as a stray: the next id after it is real media, not a stray.
    far: Option<u64>,
    pub(crate) drops: DropLog,
}
impl OrderedMedia {
    pub fn new(wait: Duration, frames: usize) -> Self {
        Self {
            wait,
            floor: wait,
            cap: wait,
            given_up: None,
            quiet_since: None,
            window_changed: false,
            frames,
            next: 0,
            pending: BTreeMap::new(),
            bytes: 0,
            ended: false,
            skipped: 0,
            late_frames: 0,
            near_at: None,
            far: None,
            drops: DropLog::default(),
        }
    }

    /// A frame given up (window or early loss) and then arriving raises the window to its
    /// observed lateness plus a step, up to `cap`; it lowers again after a quiet spell.
    pub fn adaptive(mut self, cap: Duration) -> Self {
        self.cap = cap.max(self.floor);
        self.window_changed = true;
        self
    }

    /// The late window in use now.
    #[cfg(test)]
    pub fn window(&self) -> Duration {
        self.wait
    }

    /// The window once after it changed (and once at the start when adaptive).
    pub fn take_window_change(&mut self) -> Option<Duration> {
        std::mem::take(&mut self.window_changed).then_some(self.wait)
    }

    fn set_window(&mut self, wait: Duration) {
        self.window_changed |= wait != self.wait;
        self.wait = wait;
    }

    fn note_late(&mut self, id: u64, now: Instant) {
        self.late_frames = self.late_frames.saturating_add(1);
        self.drops.record(id, DropCause::Late, now);
        if self.cap == self.floor {
            return;
        }
        self.quiet_since = Some(now);
        if let Some((ids, began)) = &self.given_up
            && ids.contains(&id)
        {
            let wanted = now.saturating_duration_since(*began) + LATE_STEP;
            self.set_window(wanted.clamp(self.wait, self.cap));
        }
    }

    fn decay(&mut self, now: Instant) {
        if self.wait <= self.floor {
            return;
        }
        let since = *self.quiet_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= LATE_QUIET {
            self.set_window(self.wait.saturating_sub(LATE_DECAY).max(self.floor));
            self.quiet_since = Some(now);
        }
    }

    /// Held ids with their arrival, for the audio gap rule.
    pub fn held(&self) -> Vec<(u64, Instant)> {
        self.pending
            .iter()
            .map(|(id, (at, _))| (*id, *at))
            .collect()
    }

    /// Gives up the next id, concealed already: it is refused as late if it still arrives, and
    /// the next drain releases the frames held after it. False while it is held or past the end.
    pub fn skip_next(&mut self, now: Instant) -> bool {
        let next = self.next.checked_add(1);
        match next {
            Some(next) if !self.ended && !self.pending.contains_key(&self.next) => {
                self.skip_to(next, DropCause::PacketLoss, now);
                true
            }
            _ => false,
        }
    }

    /// Moves the next id back to `id`, given up already, so it and the ids after it are taken again.
    pub fn rewind(&mut self, id: u64) {
        self.next = self.next.min(id);
    }

    pub fn take_late_frames(&mut self) -> usize {
        std::mem::take(&mut self.late_frames)
    }

    fn skip_to(&mut self, id: u64, cause: DropCause, now: Instant) {
        self.drops.record_range(self.next, id, cause, now);
        self.skipped += id - self.next;
        self.next = id;
    }

    pub fn push(&mut self, frame: MediaFrame, now: Instant) -> Vec<Delivery> {
        self.push_with(frame, now, &mut |_| LossEvidence::default())
    }

    /// `evidence` describes the missing ids before the first held frame; the default
    /// evidence keeps the fixed late window.
    pub fn push_with(
        &mut self,
        frame: MediaFrame,
        now: Instant,
        evidence: &mut dyn FnMut(std::ops::Range<u64>) -> LossEvidence,
    ) -> Vec<Delivery> {
        let mut out = self.drain_with(now, evidence);
        if self.ended || self.pending.contains_key(&frame.frame_id) || frame.payload.len() > BYTES {
            return out;
        }
        if frame.frame_id < self.next {
            self.note_late(frame.frame_id, now);
            return out;
        }
        // A distant id while near frames still arrive is a stray or spoofed packet: skipping to
        // it would make every real frame late. After a real outage nothing near arrives. Near
        // counts from the newest held frame, so in-order frames behind a gap still fill the window.
        let base = self
            .pending
            .last_key_value()
            .map_or(self.next, |(&id, _)| id.max(self.next));
        if frame.frame_id.saturating_sub(base) < self.frames as u64 {
            self.near_at = Some(now);
        } else if self
            .near_at
            .is_some_and(|at| now.saturating_duration_since(at) < self.wait)
            // Two consecutive distant ids are media after a burst loss that arrived with jitter;
            // a stray or spoofed packet comes alone.
            && self.far.and_then(|far| far.checked_add(1)) != Some(frame.frame_id)
        {
            self.far = Some(frame.frame_id);
            self.drops.record(frame.frame_id, DropCause::Stray, now);
            return out;
        }
        // A bounded sequence window cannot reserve arbitrary memory for a distant ID.
        while self.pending.len() >= self.frames || self.bytes + frame.payload.len() > BYTES {
            let Some((&id, _)) = self.pending.first_key_value() else {
                break;
            };
            self.bytes -= self.pending.remove(&id).unwrap().1.payload.len();
            self.skip_to(id.saturating_add(1), DropCause::WindowFull, now);
        }
        if frame.frame_id < self.next {
            self.note_late(frame.frame_id, now);
        } else {
            self.bytes += frame.payload.len();
            self.pending.insert(frame.frame_id, (now, frame));
        }
        out.extend(self.drain_with(now, evidence));
        out
    }

    #[cfg(test)]
    pub fn drain(&mut self, now: Instant) -> Vec<Delivery> {
        self.drain_with(now, &mut |_| LossEvidence::default())
    }

    pub fn drain_with(
        &mut self,
        now: Instant,
        evidence: &mut dyn FnMut(std::ops::Range<u64>) -> LossEvidence,
    ) -> Vec<Delivery> {
        let mut out = Vec::new();
        self.decay(now);
        while !self.ended {
            if let Some((_, frame)) = self.pending.remove(&self.next) {
                self.bytes -= frame.payload.len();
                out.push(Delivery {
                    frame,
                    skipped: std::mem::take(&mut self.skipped),
                });

                if let Some(next) = self.next.checked_add(1) {
                    self.next = next;
                } else {
                    self.ended = true;
                }
            } else if let Some((&first, _)) = self.pending.first_key_value() {
                let waited = self
                    .pending
                    .values()
                    .map(|(since, _)| now.saturating_duration_since(*since))
                    .max()
                    .unwrap_or_default();
                let cause = if self.pending.len() >= self.frames {
                    DropCause::WindowFull
                } else {
                    // A raised window only lengthens the expiry wait: the bridge's reorder mark
                    // after each late frame is what holds early loss back, and only for its 10 s.
                    let cause = match gap_verdict(waited, self.wait, evidence(self.next..first)) {
                        GapVerdict::Wait => break,
                        GapVerdict::WindowExpired => DropCause::PacketLoss,
                        GapVerdict::EarlyLoss => DropCause::EarlyLoss,
                    };
                    self.given_up = Some((self.next..first, now - waited));
                    cause
                };
                self.skip_to(first, cause, now);
            } else {
                break;
            }
        }
        out
    }
}
#[derive(Default)]
pub(crate) struct EventMailbox {
    queues: Mutex<EventQueues>,
    /// The worker's signal (`waiting`).
    changed: Condvar,
    /// The audio thread's own signal (`audio_waiters`), so neither waiter takes the other's wakeup.
    audio_changed: Condvar,
}

impl EventMailbox {
    pub(crate) fn lock(&self) -> LockResult<MutexGuard<'_, EventQueues>> {
        self.queues.lock()
    }

    pub(crate) fn push(&self, kind: u8, prefix: &[u8], payload: &[u8]) -> Result<(), &'static str> {
        let mut queues = self.queues.lock().unwrap();
        let result = queues.push_parts(kind, prefix, payload);
        if queues.waiting {
            self.changed.notify_one();
        }
        if queues.audio_waiters > 0 && queues.audio_lane && !queues.audio.is_empty() {
            self.audio_changed.notify_all();
        }
        result
    }

    /// While attached, audio goes only to [`Self::poll_audio`] and the worker's poll skips it.
    /// Waiting audio pollers return, so a switch takes effect at once.
    pub(crate) fn set_audio_lane(&self, attached: bool) {
        let mut queues = self.queues.lock().unwrap();
        queues.audio_lane = attached;
        queues.audio_dry_at = None;
        self.audio_changed.notify_all();
        if queues.waiting {
            self.changed.notify_one();
        }
    }

    /// The next audio event while the lane is attached, waiting at most `wait` for one. A
    /// wakeup without audio (the lane switched) returns None early; the caller polls again.
    /// `queued` is the audio the output holds but has not played yet, when the caller knows it.
    pub(crate) fn poll_audio(&self, wait: Duration, queued: Option<Duration>) -> Option<Vec<u8>> {
        let mut queues = self.queues.lock().unwrap();
        queues.audio_dry_at = queued.map(|queued| Instant::now() + queued);
        if let Some(event) = queues.pop_audio() {
            return Some(event);
        }
        if wait.is_zero() {
            return None;
        }
        queues.audio_waiters += 1;
        queues = self.audio_changed.wait_timeout(queues, wait).unwrap().0;
        queues.audio_waiters -= 1;
        queues.pop_audio()
    }

    /// Moves the transport's drop events into the queues, locking only when there are some.
    pub(crate) fn record_drops(&self, drops: &mut DropLog) {
        if !drops.is_empty() {
            self.queues.lock().unwrap().record_drops(drops);
        }
    }

    /// When the attached audio output runs out of queued audio, from its last report; None
    /// while no output reports it (detached lane, a bitstream).
    pub(crate) fn audio_dry_at(&self) -> Option<Instant> {
        self.queues.lock().unwrap().audio_dry_at
    }

    /// The video late window now; the next metrics event carries it.
    pub(crate) fn set_late_window(&self, window: Duration) {
        let mut queues = self.queues.lock().unwrap();
        queues.late_window_ms = Some(window.as_millis() as u64);
        queues.metrics_pending = true;
    }

    pub(crate) fn wake(&self) {
        let mut queues = self.queues.lock().unwrap();
        queues.wake_pending = true;
        if queues.waiting {
            self.changed.notify_one();
        }
    }

    pub(crate) fn poll(&self, wait: bool) -> Option<Vec<u8>> {
        let mut queues = self.queues.lock().unwrap();
        loop {
            // A surface change has priority over data, so the worker can reconcile first.
            if std::mem::take(&mut queues.wake_pending) && wait {
                return None;
            }
            if let Some(event) = queues.pop() {
                return Some(event);
            }
            if !wait {
                return None;
            }
            queues.waiting = true;
            queues = self.changed.wait(queues).unwrap();
            queues.waiting = false;
        }
    }
}

/// Copies a video event (tag 1) into a reused receiver buffer and writes its tag and big-endian
/// length into `header`, so the Java side gets the unit without a fresh array. False keeps the
/// owned-array path: another event, or a unit larger than the buffer.
pub(crate) fn place_video(event: &[u8], target: &mut [u8], header: &mut [u8; 5]) -> bool {
    let Ok(size) = u32::try_from(event.len()) else {
        return false;
    };
    if event.first() != Some(&1) || event.len() > target.len() {
        return false;
    }
    target[..event.len()].copy_from_slice(event);
    header[0] = 1;
    header[1..].copy_from_slice(&size.to_be_bytes());
    true
}

struct Feedback {
    received: Instant,
    of: FeedbackOf,
    event: Vec<u8>,
}
/// What a newer event replaces: the same kind for the same pad. A trigger effect names the
/// sides it sets, so one side never replaces the other.
type FeedbackOf = (u64, u64, String, bool, bool);
/// Sixteen pads with four kinds each, and room for all of them: an event is a few hundred bytes.
const FEEDBACK_EVENTS: usize = 64;
const FEEDBACK_BYTES: usize = 64 * 1024;

fn feedback_of(event: &[u8]) -> FeedbackOf {
    let value: serde_json::Value = serde_json::from_slice(event).unwrap_or_default();
    let number = |name: &str| value[name].as_u64().unwrap_or(0);
    let side = |name: &str| value[name].as_array().is_some_and(|side| !side.is_empty());
    let kind = value["kind"].as_str().unwrap_or_default().to_owned();
    (
        number("slot"),
        number("controller_generation"),
        kind,
        side("left"),
        side("right"),
    )
}

#[derive(Default)]
pub struct EventQueues {
    wake_pending: bool,
    waiting: bool,
    /// The audio thread takes audio itself (`Native.pollAudio`).
    audio_lane: bool,
    audio_waiters: usize,
    /// When the audio lane's output runs dry, from its last poll (`Native.pollAudio`).
    audio_dry_at: Option<Instant>,
    control: VecDeque<Vec<u8>>,
    /// Controller feedback in the order it came, the newest of each kind for each pad.
    feedback: VecDeque<Feedback>,
    video: VecDeque<Vec<u8>>,
    audio: VecDeque<Vec<u8>>,
    video_bytes: usize,
    audio_bytes: usize,
    audio_turn: bool,
    reset_pending: bool,
    metrics_pending: bool,
    cpu_diagnostic: Option<Vec<u8>>,
    matrix_diagnostic: Option<Vec<u8>>,
    recovery: crate::recovery::VideoRecovery,
    /// The gate closed on a transport gap without a decoder reset (reference invalidation):
    /// the decoder still holds every picture before the gap.
    soft_gap: bool,
    video_loss_events: u64,
    video_queue_dropped: u64,
    stats: crate::stats::Snapshot,
    attachment_queue_base: u64,
    gated_before_format: u64,
    audio_queue_dropped: u64,
    late_window_ms: Option<u64>,
    pub(crate) drops: DropLog,
    /// The same drops for the host's incident report (`drop-events-v1`), drained apart.
    pub(crate) host_drops: DropLog,
}
impl EventQueues {
    pub(crate) fn stats(&self) -> crate::stats::Snapshot {
        self.stats
    }
    pub(crate) fn reset_stats(&mut self) {
        self.stats = Default::default();
        self.attachment_queue_base = self.video_queue_dropped;
        self.gated_before_format = 0;
    }
    pub(crate) fn update_stats(
        &mut self,
        network: mss_transport::StreamNetworkStats,
        cpu: Option<f64>,
        udp_blocked: bool,
    ) {
        self.stats = crate::stats::Snapshot::new(
            network,
            self.video_queue_dropped - self.attachment_queue_base
                + self.gated_before_format
                + self.recovery.gated(),
            cpu,
            udp_blocked,
        );
    }

    /// Moves the transport's drop events here, where the next metrics event carries them.
    pub(crate) fn record_drops(&mut self, drops: &mut DropLog) {
        self.metrics_pending |= !drops.is_empty();
        drops.copy_into(&mut self.host_drops);
        self.drops.append(drops);
    }
    fn note_drop(&mut self, id: u64, cause: DropCause, at: Instant) {
        self.drops.record(id, cause, at);
        self.host_drops.record(id, cause, at);
    }
    fn lose_video(&mut self, cause: DropCause) {
        let now = Instant::now();
        for index in 0..self.video.len() {
            self.note_drop(pts(&self.video[index]), cause, now);
        }
        self.video_loss_events += 1;
        self.video_queue_dropped += self.video.len() as u64;
        self.video.clear();
        self.video_bytes = 0;
        self.recovery.discontinuity();
        self.soft_gap = false;
        self.reset_pending = true;
        self.metrics_pending = true;
    }
    /// A transport gap under reference invalidation: later pictures are gated, queued ones
    /// stay and the decoder is not reset. False when the gate was already closed.
    pub(crate) fn soft_gap(&mut self) -> bool {
        let open = self.recovery.ready();
        if open {
            self.recovery.discontinuity();
            self.soft_gap = true;
            self.video_loss_events += 1;
            self.metrics_pending = true;
        }
        open
    }
    /// Whether a recovery point can still reopen the gate: no reset since the soft gap.
    pub(crate) fn can_resume(&self) -> bool {
        self.soft_gap && !self.recovery.ready()
    }
    /// The next picture is the host's recovery point.
    pub(crate) fn resume_video(&mut self) {
        if self.can_resume() {
            self.recovery.resume();
            self.metrics_pending = true;
        }
        self.soft_gap = false;
    }
    /// Independent bounded queues prevent 200Hz audio from evicting a video
    /// reference. Each has a 24-event bound and shares the original 8MiB media
    /// byte budget. Every video eviction invalidates its dependent chain.
    pub fn push(&mut self, kind: u8, payload: &[u8]) -> Result<(), &'static str> {
        self.push_parts(kind, &[], payload)
    }

    fn push_parts(&mut self, kind: u8, prefix: &[u8], payload: &[u8]) -> Result<(), &'static str> {
        let len = prefix.len() + payload.len();
        if len > 4 * 1024 * 1024 + 8 {
            return Err("event exceeds limit");
        }
        if kind == 5 {
            self.lose_video(DropCause::PacketLoss);
            return Ok(());
        }
        let mut event = Vec::with_capacity(len + 1);
        event.push(kind);
        event.extend_from_slice(prefix);
        event.extend_from_slice(payload);
        match kind {
            0 => {
                if self.control.len() >= 16 || len > 65536 {
                    return Err("control consumer stalled");
                }
                self.control.push_back(event)
            }
            4 => {
                let of = feedback_of(payload);
                self.feedback.retain(|waiting| waiting.of != of);
                let mut bytes: usize = self.feedback.iter().map(|w| w.event.len()).sum();
                while self.feedback.len() >= FEEDBACK_EVENTS || bytes + event.len() > FEEDBACK_BYTES
                {
                    let Some(oldest) = self.feedback.pop_front() else {
                        break;
                    };
                    bytes -= oldest.event.len();
                }
                self.feedback.push_back(Feedback {
                    received: Instant::now(),
                    of,
                    event,
                });
            }
            6 => self.cpu_diagnostic = Some(event),
            7 => self.matrix_diagnostic = Some(event),
            1 => {
                if len < 9 {
                    self.lose_video(DropCause::QueueOverflow);
                    return Ok(());
                }
                if self.video.len() >= 24
                    || self.video_bytes + self.audio_bytes + event.len() > BYTES
                {
                    self.lose_video(DropCause::QueueOverflow);
                }
                let picture = pts(&event);
                let was_ready = self.recovery.ready();
                let before = (self.recovery.gated(), self.recovery.recovered());
                if let Some(data) = self.recovery.accept(&event[9..]) {
                    // A borrowed unit is the payload already in `event`.
                    if let std::borrow::Cow::Owned(data) = data {
                        event.truncate(9);
                        event.extend(data);
                    }
                    // Parameter-set restoration is included in the same bound.
                    if self.video_bytes + self.audio_bytes + event.len() > BYTES {
                        self.lose_video(DropCause::QueueOverflow);
                        self.note_drop(pts(&event), DropCause::QueueOverflow, Instant::now());
                        self.video_queue_dropped += 1;
                        return Ok(());
                    }
                    self.video_bytes += event.len();
                    self.video.push_back(event);
                } else if was_ready && !self.recovery.ready() {
                    self.lose_video(DropCause::KeyframeWait);
                }
                if self.recovery.gated() > before.0 {
                    self.note_drop(picture, DropCause::KeyframeWait, Instant::now());
                }
                self.metrics_pending |=
                    before != (self.recovery.gated(), self.recovery.recovered());
            }
            _ => {
                while self.audio.len() >= 24
                    || self.audio_bytes + self.video_bytes + event.len() > BYTES
                {
                    if let Some(old) = self.audio.pop_front() {
                        self.audio_bytes -= old.len();
                        self.audio_queue_dropped += 1;
                        self.metrics_pending = true;
                    } else {
                        break;
                    }
                }
                if self.audio_bytes + self.video_bytes + event.len() > BYTES {
                    self.audio_queue_dropped += 1;
                    self.metrics_pending = true;
                    return Ok(());
                }
                self.audio_bytes += event.len();
                self.audio.push_back(event)
            }
        }
        Ok(())
    }
    pub fn clear_feedback(&mut self) {
        self.feedback.clear();
    }
    pub fn clear_media(&mut self) {
        self.clear_feedback();
        self.cpu_diagnostic = None;
        self.matrix_diagnostic = None;
        self.clear_picture_and_sound();
    }
    fn clear_picture_and_sound(&mut self) {
        self.video.clear();
        self.audio.clear();
        self.video_bytes = 0;
        self.audio_bytes = 0;
        self.reset_pending = false;
        self.metrics_pending = false;
        self.gated_before_format += self.recovery.gated();
        self.recovery = crate::recovery::VideoRecovery::default();
        self.soft_gap = false;
    }
    /// A new stream: its codec decides which pictures restart decoding.
    pub fn start_video(&mut self, codec: crate::recovery::Codec) {
        self.clear_media();
        // Held until the receiver configures the new format: the worker takes this attachment's
        // audio behind its reply, and the audio lane gets it only once it is attached again.
        self.audio_lane = false;
        self.audio_dry_at = None;
        self.recovery = crate::recovery::VideoRecovery::new(codec);
    }
    pub fn switch_video(
        &mut self,
        codec: crate::recovery::Codec,
        format: &[u8],
    ) -> Result<(), &'static str> {
        self.push(0, format)?;
        self.clear_picture_and_sound();
        self.recovery = crate::recovery::VideoRecovery::new(codec);
        Ok(())
    }
    pub(crate) fn request_keyframe(&mut self) {
        // The decoder asked: what it still holds is unknown, so only a key frame will do.
        self.soft_gap = false;
        self.recovery.discontinuity();
    }
    pub fn needs_keyframe(&self) -> bool {
        !self.recovery.ready()
    }
    pub fn pop(&mut self) -> Option<Vec<u8>> {
        if let Some(event) = self.control.pop_front() {
            return Some(event);
        }
        if let Some(Feedback {
            received,
            mut event,
            ..
        }) = self.feedback.pop_front()
        {
            if let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&event[1..])
                && value.is_object()
            {
                value["_mygs_queue_age_ms"] =
                    serde_json::json!(received.elapsed().as_millis().min(u64::MAX as u128) as u64);
                event.truncate(1);
                event.extend(value.to_string().as_bytes());
            }
            return Some(event);
        }
        if std::mem::take(&mut self.reset_pending) {
            // Tag 5 is coalesced, cannot be evicted, and precedes recovered video.
            let mut event = vec![5];
            event.extend(self.metrics_with_drops().to_string().as_bytes());
            return Some(event);
        }
        if (self.audio_lane || self.audio.is_empty())
            && self.video.is_empty()
            && std::mem::take(&mut self.metrics_pending)
        {
            // Tag 6 is a coalesced diagnostic snapshot; it never resets decoding.
            let mut event = vec![6];
            event.extend(self.metrics_with_drops().to_string().as_bytes());
            return Some(event);
        }
        if let Some(event) = self.cpu_diagnostic.take() {
            return Some(event);
        }
        if let Some(event) = self.matrix_diagnostic.take() {
            return Some(event);
        }
        self.audio_turn = !self.audio_turn;
        if !self.audio_lane && !self.audio.is_empty() && (self.audio_turn || self.video.is_empty())
        {
            let value = self.audio.pop_front()?;
            self.audio_bytes -= value.len();
            Some(value)
        } else {
            let value = self.video.pop_front()?;
            self.video_bytes -= value.len();
            Some(value)
        }
    }
    /// Audio for the audio thread, only while its lane is attached.
    fn pop_audio(&mut self) -> Option<Vec<u8>> {
        if !self.audio_lane {
            return None;
        }
        let value = self.audio.pop_front()?;
        self.audio_bytes -= value.len();
        Some(value)
    }
    /// Drop events ride the metrics only when there are some, so older readers see no change.
    fn metrics_with_drops(&mut self) -> serde_json::Value {
        let mut value = self.metrics();
        if !self.drops.is_empty() {
            value["drops"] = self.drops.take_json(Instant::now());
        }
        value
    }
    pub fn metrics(&self) -> serde_json::Value {
        let mut value = serde_json::json!({"video_loss_events":self.video_loss_events,"video_queue_dropped":self.video_queue_dropped,
            "video_gated":self.recovery.gated(),"video_recoveries":self.recovery.recovered(),
            "audio_queue_dropped":self.audio_queue_dropped,"video_queued":self.video.len(),"video_bytes":self.video_bytes,
            "audio_queued":self.audio.len(),"audio_bytes":self.audio_bytes});
        if let Some(ms) = self.late_window_ms {
            value["late_window_ms"] = ms.into();
        }
        value
    }
}
/// A video event's presentation timestamp in microseconds, after its kind byte.
fn pts(event: &[u8]) -> u64 {
    event
        .get(1..9)
        .map_or(0, |pts| u64::from_be_bytes(pts.try_into().unwrap()))
}
#[cfg(test)]
mod tests {
    use super::*;
    use mss_transport::MediaKind;
    #[test]
    fn idle_poll_wakes_for_events_and_surface_changes() {
        let mailbox = EventMailbox::default();
        mailbox.push(0, &[], b"control").unwrap();
        mailbox.wake();
        assert_eq!(mailbox.poll(true), None);
        assert_eq!(mailbox.poll(true).unwrap(), b"\0control");
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let mailbox = &mailbox;
            scope.spawn(move || {
                while !mailbox.lock().unwrap().waiting {
                    std::thread::yield_now();
                }
                mailbox.push(3, &123_u64.to_be_bytes(), b"pcm").unwrap();
                tx.send(()).unwrap();
            });
            assert_eq!(mailbox.poll(true).unwrap(), b"\x03\0\0\0\0\0\0\0{pcm");
            rx.recv().unwrap();
        });
        assert_eq!(mailbox.poll(false), None);
    }

    fn wait_until(condition: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < until, "timed out");
            std::thread::yield_now();
        }
    }
    #[test]
    fn the_lane_reports_when_its_output_runs_dry_until_it_detaches() {
        let mailbox = EventMailbox::default();
        mailbox.set_audio_lane(true);
        let before = Instant::now();
        mailbox.poll_audio(Duration::ZERO, Some(Duration::from_millis(30)));
        let dry_at = mailbox.audio_dry_at().unwrap();
        assert!(dry_at >= before + Duration::from_millis(30));
        mailbox.poll_audio(Duration::ZERO, None);
        assert_eq!(mailbox.audio_dry_at(), None);
        mailbox.poll_audio(Duration::ZERO, Some(Duration::ZERO));
        mailbox.set_audio_lane(false);
        assert_eq!(mailbox.audio_dry_at(), None);
    }
    #[test]
    fn the_worker_poll_skips_audio_while_the_lane_is_attached() {
        let mailbox = EventMailbox::default();
        mailbox.set_audio_lane(true);
        mailbox.push(2, &[], b"pcm").unwrap();
        mailbox.push(0, &[], b"control").unwrap();
        mailbox.lock().unwrap().metrics_pending = true;
        assert_eq!(mailbox.poll(false).unwrap()[0], 0);
        // Queued audio is the lane's: it does not hold back the idle metrics either.
        assert_eq!(mailbox.poll(false).unwrap()[0], 6);
        assert_eq!(mailbox.poll(false), None);
        assert_eq!(
            mailbox.poll_audio(Duration::ZERO, None).unwrap(),
            b"\x02pcm"
        );
        mailbox.push(3, &[0; 8], b"pcm").unwrap();
        // Detached, the worker takes audio again and the lane gets none.
        mailbox.set_audio_lane(false);
        assert_eq!(mailbox.poll_audio(Duration::ZERO, None), None);
        assert_eq!(mailbox.poll(false).unwrap()[0], 3);
    }
    #[test]
    fn a_new_stream_holds_the_lane_until_the_receiver_attaches_it_again() {
        let mailbox = EventMailbox::default();
        mailbox.set_audio_lane(true);
        mailbox.lock().unwrap().start_video(Default::default());
        mailbox.push(0, &[], b"reply").unwrap();
        mailbox.push(3, &[0; 8], b"pcm").unwrap();
        assert_eq!(mailbox.poll_audio(Duration::ZERO, None), None);
        assert_eq!(mailbox.poll(false).unwrap(), b"\0reply");
        assert_eq!(mailbox.poll(false).unwrap()[0], 3);
        mailbox.set_audio_lane(true);
        mailbox.push(3, &[0; 8], b"pcm").unwrap();
        assert_eq!(mailbox.poll_audio(Duration::ZERO, None).unwrap()[0], 3);
    }
    #[test]
    fn the_audio_waiter_takes_audio_while_the_video_waiter_waits() {
        let mailbox = EventMailbox::default();
        mailbox.set_audio_lane(true);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| mailbox.poll(true));
            wait_until(|| mailbox.lock().unwrap().waiting);
            let audio = scope.spawn(|| mailbox.poll_audio(Duration::from_secs(5), None));
            wait_until(|| mailbox.lock().unwrap().audio_waiters == 1);
            let started = Instant::now();
            mailbox.push(3, &[0; 8], b"pcm").unwrap();
            assert_eq!(audio.join().unwrap().unwrap(), b"\x03\0\0\0\0\0\0\0\0pcm");
            assert!(started.elapsed() < Duration::from_secs(2));
            // The worker still waits: the audio never reached it.
            assert!(!worker.is_finished());
            assert!(mailbox.lock().unwrap().waiting);
            mailbox.push(0, &[], b"control").unwrap();
            assert_eq!(worker.join().unwrap().unwrap(), b"\0control");
        });
    }
    #[test]
    fn neither_waiter_loses_a_wakeup_to_the_other() {
        let mailbox = EventMailbox::default();
        mailbox.set_audio_lane(true);
        for round in 0..200_u8 {
            std::thread::scope(|scope| {
                let worker = scope.spawn(|| mailbox.poll(true));
                let audio = scope.spawn(|| mailbox.poll_audio(Duration::from_secs(5), None));
                wait_until(|| {
                    let queues = mailbox.lock().unwrap();
                    queues.waiting && queues.audio_waiters == 1
                });
                // Both arrive back to back: a shared signal woken once would leave one asleep
                // until its 5 s timeout.
                let started = Instant::now();
                mailbox.push(2, &[], &[round]).unwrap();
                mailbox.push(0, &[], &[round]).unwrap();
                assert_eq!(audio.join().unwrap().unwrap(), [2, round]);
                assert_eq!(worker.join().unwrap().unwrap(), [0, round]);
                assert!(started.elapsed() < Duration::from_secs(2));
            });
        }
    }
    #[test]
    fn detaching_the_lane_releases_a_waiting_audio_poll_at_once() {
        let mailbox = EventMailbox::default();
        mailbox.set_audio_lane(true);
        std::thread::scope(|scope| {
            let started = Instant::now();
            let audio = scope.spawn(|| mailbox.poll_audio(Duration::from_secs(5), None));
            wait_until(|| mailbox.lock().unwrap().audio_waiters == 1);
            mailbox.set_audio_lane(false);
            assert_eq!(audio.join().unwrap(), None);
            assert!(started.elapsed() < Duration::from_secs(2));
        });
    }

    fn frame(id: u64) -> MediaFrame {
        MediaFrame {
            kind: MediaKind::Audio,
            epoch: 0,
            pts_ns: None,
            frame_id: id,
            payload: vec![id as u8; 4],
        }
    }
    #[test]
    fn reordered_pcm_is_contiguous_and_replays_never_play() {
        let now = Instant::now();
        let mut q = OrderedMedia::new(Duration::from_millis(20), 8);
        assert!(q.push(frame(1), now).is_empty());
        let values = q.push(frame(0), now);
        assert_eq!(
            values.iter().map(|d| d.frame.frame_id).collect::<Vec<_>>(),
            [0, 1]
        );
        assert!(q.push(frame(1), now).is_empty());
        assert!(q.push(frame(0), now).is_empty());
    }
    #[test]
    fn a_fragment_late_by_60ms_is_not_a_loss_with_an_80ms_window() {
        let now = Instant::now();
        let mut order = OrderedMedia::new(VIDEO_WINDOW, VIDEO_FRAMES);
        let mut assembly = mss_transport::Reassembler::default();
        let payload = vec![1; 2000];
        let fragments =
            mss_transport::fragment_epoch(MediaKind::Video, 0, 0, &payload, 1200).unwrap();
        assert_eq!(fragments.len(), 2);
        assert!(assembly.push(&fragments[0], now).unwrap().is_none());
        assert!(
            order
                .push(
                    MediaFrame {
                        kind: MediaKind::Video,
                        ..frame(1)
                    },
                    now
                )
                .is_empty()
        );
        let arrival = now + Duration::from_millis(60);
        assert!(order.drain(arrival).is_empty());
        let complete = assembly.push(&fragments[1], arrival).unwrap().unwrap();
        let delivered = order.push(complete, arrival);
        assert_eq!(delivered.len(), 2);
        assert_eq!(delivered[0].frame.payload, payload);
        assert!(delivered.iter().all(|delivery| delivery.skipped == 0));
        assert_eq!(order.take_late_frames(), 0);
    }

    #[test]
    fn early_loss_evidence_releases_a_gap_at_once_and_names_the_cause() {
        let now = Instant::now();
        let loss = LossEvidence {
            early_loss: true,
            newer_arrived: true,
            ..Default::default()
        };
        for (evidence, early) in [
            (loss, true),
            (LossEvidence::default(), false),
            (
                LossEvidence {
                    fec_can_complete: true,
                    ..loss
                },
                false,
            ),
            (
                LossEvidence {
                    reordered: true,
                    ..loss
                },
                false,
            ),
        ] {
            let mut order = OrderedMedia::new(VIDEO_WINDOW, VIDEO_FRAMES);
            let mut asked = vec![];
            let delivered = order.push_with(frame(2), now, &mut |missing| {
                asked.push(missing);
                evidence
            });
            assert_eq!(asked[0], 0..2);
            assert_eq!(delivered.len(), usize::from(early), "{evidence:?}");
            let delivered = if early {
                delivered
            } else {
                // The fixed window, exactly as without the evidence.
                assert!(
                    order
                        .drain_with(now + VIDEO_WINDOW - Duration::from_millis(1), &mut |_| {
                            evidence
                        })
                        .is_empty()
                );
                order.drain_with(now + VIDEO_WINDOW, &mut |_| evidence)
            };
            assert_eq!(delivered[0].skipped, 2);
            let cause = if early {
                DropCause::EarlyLoss
            } else {
                DropCause::PacketLoss
            };
            assert_eq!(
                order
                    .drops
                    .events()
                    .map(|event| (event.id, event.cause))
                    .collect::<Vec<_>>(),
                [(0, cause), (1, cause)]
            );
        }
    }

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    /// Gives up ids `from..to` at `start + window` and returns that moment.
    fn expire(order: &mut OrderedMedia, from: u64, to: u64, start: Instant) -> Instant {
        assert!(order.push(frame(to), start).is_empty());
        let deadline = start + order.window();
        let out = order.drain(deadline);
        assert_eq!((out.len(), out[0].skipped), (1, to - from));
        deadline
    }

    #[test]
    fn a_late_frame_raises_the_window_to_its_lateness_plus_a_step_up_to_the_cap() {
        let start = Instant::now();
        let mut order = OrderedMedia::new(ms(40), VIDEO_FRAMES).adaptive(LATE_WINDOW_CAP);
        assert_eq!(order.take_window_change(), Some(ms(40)));
        expire(&mut order, 0, 2, start);
        assert!(order.push(frame(1), start + ms(70)).is_empty());
        assert_eq!(order.take_late_frames(), 1);
        assert_eq!(order.take_window_change(), Some(ms(80)));
        // The wider window now holds a gap the 40 ms one gave up.
        let next = start + ms(100);
        assert!(order.push(frame(4), next).is_empty());
        assert!(order.drain(next + ms(79)).is_empty());
        assert!(order.push(frame(3), next + ms(79)).len() == 2);
        // A frame later than the cap allows raises the window only to the cap.
        let gap = expire(&mut order, 5, 6, start + ms(300));
        order.push(frame(5), gap + ms(500));
        assert_eq!(order.window(), LATE_WINDOW_CAP);
        assert_eq!(order.take_window_change(), Some(LATE_WINDOW_CAP));
    }

    #[test]
    fn the_window_lowers_by_5ms_after_20s_without_a_late_frame_and_stops_at_the_floor() {
        let start = Instant::now();
        let mut order = OrderedMedia::new(ms(40), VIDEO_FRAMES).adaptive(LATE_WINDOW_CAP);
        expire(&mut order, 0, 2, start);
        let late = start + ms(50);
        order.push(frame(1), late);
        assert_eq!(order.window(), ms(60));
        order.drain(late + LATE_QUIET - ms(1));
        assert_eq!(order.window(), ms(60));
        order.drain(late + LATE_QUIET);
        assert_eq!(order.window(), ms(55));
        order.drain(late + LATE_QUIET * 2);
        assert_eq!(order.window(), ms(50));
        for step in 3..10 {
            order.drain(late + LATE_QUIET * step);
        }
        assert_eq!(order.window(), ms(40));
        assert_eq!(order.take_window_change(), Some(ms(40)));
        order.drain(late + LATE_QUIET * 20);
        assert_eq!(order.take_window_change(), None);
    }

    #[test]
    fn an_early_loss_frame_arriving_late_raises_the_window_but_early_loss_still_gives_up_at_once() {
        let start = Instant::now();
        let mut order = OrderedMedia::new(ms(40), VIDEO_FRAMES).adaptive(LATE_WINDOW_CAP);
        let loss = LossEvidence {
            early_loss: true,
            newer_arrived: true,
            ..Default::default()
        };
        // Early loss gives the isolated spike up at once; the frame then arrives 50 ms on.
        assert_eq!(order.push_with(frame(2), start, &mut |_| loss).len(), 1);
        order.push_with(frame(1), start + ms(50), &mut |_| loss);
        assert_eq!(order.window(), ms(60));
        // While the bridge's reorder mark lasts, the next gap is held for the raised window.
        let reordered = LossEvidence {
            reordered: true,
            ..loss
        };
        let next = start + ms(100);
        assert!(
            order
                .push_with(frame(4), next, &mut |_| reordered)
                .is_empty()
        );
        assert!(
            order
                .drain_with(next + ms(59), &mut |_| reordered)
                .is_empty()
        );
        assert_eq!(
            order
                .push_with(frame(3), next + ms(59), &mut |_| reordered)
                .len(),
            2
        );
        // Once the mark has gone, the raised window does not hold early loss back: the Low
        // choice keeps recovering at once for the minutes the window takes to decay.
        let later = start + ms(200);
        assert_eq!(order.push_with(frame(6), later, &mut |_| loss).len(), 1);
        assert!(order.window() > ms(40));
        // Back at the floor, early loss gives gaps up at once again.
        for step in 1..=4 {
            order.drain_with(start + ms(50) + LATE_QUIET * step, &mut |_| loss);
        }
        assert_eq!(order.window(), ms(40));
        let quiet = start + LATE_QUIET * 5;
        assert_eq!(order.push_with(frame(8), quiet, &mut |_| loss).len(), 1);
        // Without adaptive (the audio queue) a late frame changes nothing.
        let mut fixed = OrderedMedia::new(ms(20), 8);
        expire(&mut fixed, 0, 2, start);
        fixed.push(frame(1), start + ms(70));
        assert_eq!(fixed.take_late_frames(), 1);
        assert_eq!((fixed.window(), fixed.take_window_change()), (ms(20), None));
        // A Latency choice above the cap is kept as it is.
        let mut wide = OrderedMedia::new(ms(160), VIDEO_FRAMES).adaptive(LATE_WINDOW_CAP);
        expire(&mut wide, 0, 2, start);
        wide.push(frame(1), start + ms(400));
        assert_eq!(wide.window(), ms(160));
    }

    #[test]
    fn the_late_window_rides_the_next_metrics() {
        let mailbox = EventMailbox::default();
        assert!(
            mailbox
                .lock()
                .unwrap()
                .metrics()
                .get("late_window_ms")
                .is_none()
        );
        mailbox.set_late_window(ms(85));
        let event = mailbox.poll(false).unwrap();
        assert_eq!(event[0], 6);
        let value: serde_json::Value = serde_json::from_slice(&event[1..]).unwrap();
        assert_eq!(value["late_window_ms"], 85);
    }

    #[test]
    fn late_and_skipped_frames_are_counted() {
        let now = Instant::now();
        let mut order = OrderedMedia::new(VIDEO_WINDOW, VIDEO_FRAMES);
        assert!(order.push(frame(3), now).is_empty());
        let mut report = mss_transport::DeliveryWindow::new(now);
        let deadline = now + Duration::from_millis(80);
        for delivery in order.drain(deadline) {
            report.ordered_video(delivery.frame.payload.len(), delivery.skipped);
        }
        assert!(order.push(frame(1), deadline).is_empty());
        for _ in 0..order.take_late_frames() {
            report.late_video();
        }
        assert_eq!(order.take_late_frames(), 0);
        let report = report.take_due(now + Duration::from_secs(1)).unwrap();
        assert_eq!(
            (
                report.late_frames,
                report.skipped_frames,
                report.video_bytes
            ),
            (1, 3, 4)
        );
    }

    #[test]
    fn loss_has_bounded_wait_and_marks_video_discontinuity() {
        let now = Instant::now();
        let mut q = OrderedMedia::new(VIDEO_WINDOW, VIDEO_FRAMES);
        assert!(q.push(frame(2), now).is_empty());
        assert!(
            q.drain(now + VIDEO_WINDOW - Duration::from_millis(1))
                .is_empty()
        );
        let out = q.drain(now + VIDEO_WINDOW);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].skipped, 2);
        assert_eq!(out[0].frame.frame_id, 2);
        assert!(q.push(frame(1), now).is_empty());
    }
    #[test]
    fn a_distant_id_cannot_skip_a_flowing_stream_but_follows_an_outage() {
        let now = Instant::now();
        let ids = |out: Vec<Delivery>| out.iter().map(|d| d.frame.frame_id).collect::<Vec<_>>();
        let mut q = OrderedMedia::new(VIDEO_WINDOW, VIDEO_FRAMES);
        assert_eq!(ids(q.push(frame(0), now)), [0]);
        assert!(q.push(frame(1_000_000), now).is_empty());
        assert!(q.drain(now + VIDEO_WINDOW * 2).is_empty());
        assert_eq!(ids(q.push(frame(1), now + VIDEO_WINDOW * 2)), [1]);
        // Nothing near for a whole late window: a real outage, so the stream moves on.
        let later = now + VIDEO_WINDOW * 3;
        assert!(q.push(frame(500), later).is_empty());
        let out = q.drain(later + VIDEO_WINDOW);
        assert_eq!(
            (
                ids(q.push(frame(501), later + VIDEO_WINDOW)),
                out[0].frame.frame_id
            ),
            (vec![501], 500)
        );
    }
    #[test]
    fn a_run_of_distant_ids_right_after_a_late_burst_is_followed() {
        let now = Instant::now();
        let ids = |out: Vec<Delivery>| out.iter().map(|d| d.frame.frame_id).collect::<Vec<_>>();
        let mut q = OrderedMedia::new(VIDEO_WINDOW, VIDEO_FRAMES);
        // The access point delivers a held run late, then drops the rest of the burst.
        for id in 0..=10 {
            q.push(frame(id), now);
        }
        assert!(q.push(frame(31), now + ms(1)).is_empty());
        // The next id after it is a run: real media, held at once rather than a late window on.
        assert!(q.push(frame(32), now + ms(2)).is_empty());
        assert_eq!(ids(q.drain(now + ms(2) + VIDEO_WINDOW)), [32]);
        // Two lone distant ids are still strays.
        assert!(q.push(frame(1_000), now + ms(3)).is_empty());
        assert!(q.push(frame(2_000), now + ms(4)).is_empty());
        assert_eq!(ids(q.push(frame(33), now + ms(5))), [33]);
    }
    #[test]
    fn in_order_frames_behind_a_gap_fill_the_window_and_skip_it() {
        let now = Instant::now();
        let ids = |out: Vec<Delivery>| out.iter().map(|d| d.frame.frame_id).collect::<Vec<_>>();
        let mut q = OrderedMedia::new(VIDEO_WINDOW, VIDEO_FRAMES);
        assert_eq!(ids(q.push(frame(0), now)), [0]);
        // Frame 1 is lost; 2..=16 wait behind it inside one late window.
        for id in 2..=16 {
            assert!(
                q.push(frame(id), now + Duration::from_millis(id))
                    .is_empty()
            );
        }
        let out = q.push(frame(17), now + Duration::from_millis(17));
        assert_eq!(ids(out), (2..=17).collect::<Vec<_>>());
        assert_eq!(causes(&q.drops), [(1, "window_full")]);
        // A forged distant id is still refused, and logged as stray.
        assert!(
            q.push(frame(1_000), now + Duration::from_millis(18))
                .is_empty()
        );
        assert_eq!(
            ids(q.push(frame(18), now + Duration::from_millis(19))),
            [18]
        );
        assert_eq!(causes(&q.drops)[1], (1_000, "stray"));
    }
    fn causes(log: &DropLog) -> Vec<(u64, &'static str)> {
        log.events().map(|e| (e.id, e.cause.name())).collect()
    }
    #[test]
    fn transport_drops_name_their_cause() {
        let now = Instant::now();
        let mut q = OrderedMedia::new(VIDEO_WINDOW, 2);
        assert!(q.push(frame(2), now).is_empty());
        q.drain(now + VIDEO_WINDOW);
        assert!(q.push(frame(1), now + VIDEO_WINDOW).is_empty());
        q.push(frame(5), now + VIDEO_WINDOW);
        q.push(frame(6), now + VIDEO_WINDOW);
        assert_eq!(
            causes(&q.drops),
            [
                (0, "packet_loss"),
                (1, "packet_loss"),
                (1, "late"),
                (3, "window_full"),
                (4, "window_full")
            ]
        );
    }
    #[test]
    fn queue_drops_carry_the_picture_timestamp_and_ride_the_next_metrics() {
        let mut q = EventQueues::default();
        let mut idr = 7_u64.to_be_bytes().to_vec();
        idr.extend([
            0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
        ]);
        q.push(1, &idr).unwrap();
        q.push(5, b"gap").unwrap();
        let mut bare = 9_u64.to_be_bytes().to_vec();
        bare.extend([0, 0, 1, 0x41, 0xe0]);
        q.push(1, &bare).unwrap();
        assert_eq!(causes(&q.drops), [(7, "packet_loss"), (9, "keyframe_wait")]);
        let reset = q.pop().unwrap();
        assert_eq!(reset[0], 5);
        let value: serde_json::Value = serde_json::from_slice(&reset[1..]).unwrap();
        assert_eq!(value["drops"]["events"][1]["cause"], "keyframe_wait");
        assert_eq!(value["drops"]["events"][1]["id"], 9);
        assert!(q.drops.is_empty());
        for _ in 0..25 {
            q.push(1, &idr).unwrap();
        }
        assert!(causes(&q.drops).iter().all(|d| *d == (7, "queue_overflow")));
        assert_eq!(q.drops.events().count(), 24);
    }
    #[test]
    fn media_saturation_cannot_evict_stream_ack() {
        let mut q = EventQueues::default();
        q.push(0, b"stream-ack").unwrap();
        for _ in 0..100 {
            q.push(1, &vec![1; 1024 * 1024]).unwrap()
        }
        assert!(q.video.len() <= 24);
        assert!(q.video_bytes <= BYTES);
        assert_eq!(q.pop().unwrap(), b"\0stream-ack");
    }
    #[test]
    fn audio_pressure_does_not_evict_a_video_reference() {
        let mut q = EventQueues::default();
        let mut reference = vec![0; 8];
        reference.extend([
            0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
        ]);
        q.push(1, &reference).unwrap();
        for _ in 0..200 {
            q.push(3, &[0; 968]).unwrap();
        }
        let mut video = Vec::new();
        while let Some(event) = q.pop() {
            if event[0] == 1 {
                video.push(event);
            }
        }
        assert_eq!(video.len(), 1);
        assert!(video[0].ends_with(&reference[8..]));
    }
    #[test]
    fn isolated_media_queues_share_the_original_aggregate_byte_bound() {
        let mut q = EventQueues::default();
        let mut idr = vec![0; 8];
        idr.extend([
            0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
        ]);
        idr.resize(4 * 1024 * 1024 + 8, 0);
        q.push(1, &idr).unwrap();
        assert_eq!(q.video.len(), 1);
        q.push(3, &vec![0; 4 * 1024 * 1024 + 8]).unwrap();
        assert_eq!(q.video.len(), 1);
        assert_eq!(q.audio.len(), 0);
        assert_eq!(q.audio_queue_dropped, 1);
        assert!(q.video_bytes + q.audio_bytes <= BYTES);
        let mut p = vec![0; 8];
        p.extend([0, 0, 1, 0x41, 0xe0]);
        p.resize(4 * 1024 * 1024 + 8, 0);
        q.push(1, &p).unwrap();
        assert!(q.reset_pending);
        assert!(q.video.is_empty());
        assert_eq!(q.video_queue_dropped, 1);
        assert!(q.video_bytes + q.audio_bytes <= BYTES);
    }
    #[test]
    fn video_units_reuse_one_buffer_and_oversized_units_keep_the_array_path() {
        let mut target = vec![0u8; 64];
        let address = target.as_ptr();
        let mut header = [0u8; 5];
        for size in [10usize, 64, 33, 10] {
            let mut event = vec![7u8; size];
            event[0] = 1;
            assert!(super::place_video(&event, &mut target, &mut header));
            assert_eq!(header, [1, 0, 0, 0, size as u8]);
            assert_eq!(&target[..size], &event[..]);
        }
        // Steady state writes into the same buffer: no per-frame allocation on the Java side.
        assert_eq!(target.as_ptr(), address);
        assert_eq!(target.capacity(), 64);
        let mut big = vec![0u8; 65];
        big[0] = 1;
        assert!(!super::place_video(&big, &mut target, &mut header));
        assert!(!super::place_video(&[2, 0, 0], &mut target, &mut header));
        assert!(!super::place_video(&[], &mut target, &mut header));
    }
    #[test]
    fn attachment_reset_drops_old_parameters_and_diagnostics_cannot_overtake_video() {
        let mut q = EventQueues::default();
        let mut idr = vec![0; 8];
        idr.extend([
            0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
        ]);
        q.push(1, &idr).unwrap();
        assert_eq!(q.pop().unwrap()[0], 1);
        assert_eq!(q.pop().unwrap()[0], 6);
        q.clear_media();
        let mut bare = vec![0; 8];
        bare.extend([0, 0, 1, 0x65, 0xb8]);
        q.push(1, &bare).unwrap();
        assert!(q.video.is_empty());
        q.push(1, &idr).unwrap();
        assert_eq!(q.pop().unwrap()[0], 1);
        q.push(5, b"gap").unwrap();
        q.push(1, &bare).unwrap();
        assert_eq!(q.pop().unwrap()[0], 5);
        assert_eq!(q.pop().unwrap()[0], 1);
        assert_eq!(q.pop().unwrap()[0], 6);
    }
    #[test]
    fn stalled_critical_consumer_fails_closed() {
        let mut q = EventQueues::default();
        for _ in 0..16 {
            q.push(0, b"ack").unwrap()
        }
        assert!(q.push(0, b"ack").is_err());
        assert_eq!(q.control.len(), 16);
    }
    #[test]
    fn pressure_never_moves_sequence_backwards_and_marks_loss() {
        let now = Instant::now();
        let mut q = OrderedMedia::new(VIDEO_WINDOW, VIDEO_FRAMES);
        let large = |id| MediaFrame {
            kind: MediaKind::Video,
            epoch: 0,
            pts_ns: None,
            frame_id: id,
            payload: vec![0; 4 * 1024 * 1024],
        };
        assert!(q.push(large(1), now).is_empty());
        assert!(q.push(large(2), now).is_empty());
        let frames = q.push(frame(0), now);
        assert_eq!(
            frames.iter().map(|d| d.frame.frame_id).collect::<Vec<_>>(),
            [2]
        );
        assert_eq!(frames[0].skipped, 2);
        assert!(q.push(frame(1), now).is_empty());
        assert!(q.pending.len() <= VIDEO_FRAMES);
        assert!(q.bytes <= BYTES);
    }
    #[test]
    fn feedback_keeps_native_queue_age_for_haptic_lease() {
        let mut q = EventQueues::default();
        q.push(4, b"{\"kind\":\"rumble\",\"duration_ms\":100}")
            .unwrap();
        q.feedback[0].received = Instant::now() - Duration::from_millis(500);
        let event = q.pop().unwrap();
        let value: serde_json::Value = serde_json::from_slice(&event[1..]).unwrap();
        assert!(value["_mygs_queue_age_ms"].as_u64().unwrap() >= 500);
    }
    #[test]
    fn each_pads_newest_feedback_of_each_kind_is_kept_in_order() {
        let mut q = EventQueues::default();
        for event in [
            r#"{"kind":"rumble","slot":0,"controller_generation":1,"strong":1}"#,
            r#"{"kind":"light","slot":0,"controller_generation":1,"rgb":[1,2,3]}"#,
            r#"{"kind":"player_leds","slot":0,"controller_generation":1,"mask":4}"#,
            r#"{"kind":"rumble","slot":1,"controller_generation":1,"strong":2}"#,
            r#"{"kind":"adaptive_triggers","slot":0,"controller_generation":1,"left":[1],"right":[]}"#,
            r#"{"kind":"adaptive_triggers","slot":0,"controller_generation":1,"left":[],"right":[2]}"#,
            // Newer rumble for the first pad: it takes the older one's place, at its own time.
            r#"{"kind":"rumble","slot":0,"controller_generation":1,"strong":9}"#,
        ] {
            q.push(4, event.as_bytes()).unwrap();
        }
        let got: Vec<serde_json::Value> = std::iter::from_fn(|| q.pop())
            .map(|event| serde_json::from_slice(&event[1..]).unwrap())
            .collect();
        let kinds: Vec<&str> = got.iter().map(|v| v["kind"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            [
                "light",
                "player_leds",
                "rumble",
                "adaptive_triggers",
                "adaptive_triggers",
                "rumble"
            ]
        );
        assert_eq!(
            (got[2]["slot"].as_u64(), got[5]["strong"].as_u64()),
            (Some(1), Some(9))
        );
    }
    #[test]
    fn waiting_feedback_is_bounded() {
        let mut q = EventQueues::default();
        for slot in 0..200 {
            let event = format!(r#"{{"kind":"rumble","slot":{slot}}}"#);
            q.push(4, event.as_bytes()).unwrap();
        }
        assert_eq!(q.feedback.len(), FEEDBACK_EVENTS);
        for slot in 0..20 {
            let report = "7".repeat(20_000);
            let event = format!(r#"{{"kind":"raw_hid","slot":{slot},"report":"{report}"}}"#);
            q.push(4, event.as_bytes()).unwrap();
        }
        let bytes: usize = q.feedback.iter().map(|waiting| waiting.event.len()).sum();
        assert!(bytes <= FEEDBACK_BYTES && !q.feedback.is_empty());
        q.clear_feedback();
        assert!(q.pop().is_none());
    }
}
