//! Replace the media worker while retaining the screen's input lease and its game.
use super::*;
use crate::{
    StreamFormat,
    live_settings::{LiveCapture, LiveContext},
};
use mss_capture::{OutputMode, SessionChannel};

/// Owned readiness and delivery checkpoints. The host waits outside its state
/// lock, then validates the attachment before accepting the format.
pub struct LiveMediaRestart {
    format: StreamFormat,
    deadline: tokio::time::Instant,
    ready: oneshot::Receiver<()>,
    delivery: oneshot::Sender<()>,
    /// The old lead's hub after a staged switch: the new lead's lane in it is dropped once
    /// the old capture has stopped feeding it.
    retired: Option<viewers::Hub>,
}

impl LiveMediaRestart {
    pub async fn ready(&mut self) -> Result<StreamFormat> {
        // Includes up to five seconds to join the old worker.
        let ready = tokio::time::timeout_at(self.deadline, &mut self.ready).await;
        if let Some(hub) = self.retired.take() {
            // Its sender holds the hub, so the lane would never see its feed close.
            hub.drop_lanes();
        }
        ready
            .context("live capture readiness timed out")?
            .context("live capture ended before its first video/audio")?;
        Ok(self.format)
    }

    pub fn release(self) -> Result<()> {
        self.delivery
            .send(())
            .map_err(|_| anyhow::anyhow!("live capture is no longer waiting"))
    }

    /// Complete the restart only after the format writer has handed the event to QUIC.
    pub async fn release_after_format(self, written: oneshot::Receiver<()>) -> Result<()> {
        written.await.context("stream format publication ended")?;
        self.release()
    }
}

fn replacement_spec(
    mut spec: attachment::AttachmentSpec,
    video: &VideoConfig,
) -> Result<attachment::AttachmentSpec> {
    let epoch = spec.epoch.checked_add(1).context("media epoch exhausted")?;
    let resized = (spec.video.width, spec.video.height, spec.video.fps)
        != (video.width, video.height, video.fps);
    spec.video.width = video.width;
    spec.video.height = video.height;
    spec.video.fps = video.fps;
    let new_encoder = (spec.video.codec, &spec.video.encoder) != (video.codec, &video.encoder);
    spec.video.codec = video.codec;
    spec.video.container = video.container;
    spec.video.encoder = video.encoder.clone();
    spec.video.hdr = video.hdr;
    spec.video.ten_bit = video.ten_bit;
    spec.video.chroma_444 = video.chroma_444;
    spec.video.validate()?;
    spec.epoch = epoch;
    if resized && spec.loopback_rate {
        // The self-stream keeps its fixed loopback rate at the new size.
        spec.video.bitrate_kbps = bitrate::loopback_kbps(&spec.video, spec.limit_kbps);
    } else if resized && spec.bitrate_feedback.is_some() {
        // Automatic bitrate starts again from the new size.
        spec.video.bitrate_kbps = bitrate::restart_kbps(&spec.video, spec.limit_kbps);
    }
    if spec.bitrate_feedback.is_some() {
        // A fallback encoder without live rate control keeps the starting rate.
        spec.bitrate_feedback = (!new_encoder || mss_capture::supports_live_bitrate(&spec.video))
            .then(|| bitrate::Feedback::new(spec.route.clone()));
    }
    spec.keyframe = Arc::default();
    Ok(spec)
}

/// The host's side of a held replacement ([`RunningGame::begin_held_live_media`]): `retired`
/// says the old capture stopped; sending `resume` starts the new one, dropping it withdraws it.
pub struct HeldStart {
    pub retired: oneshot::Receiver<()>,
    pub resume: oneshot::Sender<()>,
}

fn start_replacement(
    spec: attachment::AttachmentSpec,
    previous: MediaTask,
    hold: Option<attachment::StartHold>,
) -> (MediaTask, LiveMediaRestart) {
    let live_format = lists_live_format(&spec.capabilities);
    let format = StreamFormat {
        epoch: spec.epoch,
        width: spec.video.width,
        height: spec.video.height,
        fps: spec.video.fps,
        codec: live_format.then_some(spec.video.codec),
        hdr: live_format.then_some(spec.video.hdr),
    };
    let (ready_send, ready) = oneshot::channel();
    let (delivery, delivery_recv) = oneshot::channel();
    // One deadline covers retiring the old worker, retries, and first packets.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let gate = attachment::DeliveryGate {
        deadline,
        ready: ready_send,
        delivery: delivery_recv,
        hold,
    };
    let task = attachment::start(spec, Some(previous), Some(gate));
    (
        task,
        LiveMediaRestart {
            format,
            deadline,
            ready,
            delivery,
            retired: None,
        },
    )
}

fn lists_live_format(capabilities: &crate::ClientCapabilities) -> bool {
    let wanted = mss_transport::LIVE_FORMAT_CAPABILITY;
    capabilities
        .receiver_capabilities
        .iter()
        .any(|c| c == wanted)
}

/// What a codec change of the screen's stream starts from.
pub struct CodecSource {
    pub video: VideoConfig,
    /// The codecs the receiver plays.
    pub codecs: Vec<mss_media::VideoCodec>,
    /// The capture hands the encoder GPU frames, so only NVENC or VA-API fit.
    pub gpu_only: bool,
}

impl RunningGame {
    /// The screen's stream, when its receiver rebuilds its decoder for a new codec.
    pub fn codec_source(&self) -> Option<CodecSource> {
        let spec = self.lead_spec()?;
        lists_live_format(&spec.capabilities).then(|| CodecSource {
            video: spec.video.clone(),
            codecs: spec.capabilities.codecs.clone(),
            gpu_only: self.gpu_capture,
        })
    }

    /// The screen's media failed by itself: not a peer loss and not a refused live change.
    pub fn media_failed_alone(&self) -> bool {
        self.peer.is_some()
            && self.live_media_error.is_none()
            && self.tasks.iter().any(|task| task.failed_unexpectedly())
    }

    /// A failed capture the host restarts instead of detaching the screen: it failed
    /// by itself and the screen follows format events.
    fn capture_restartable(&self) -> bool {
        self.media_failed_alone() && self.screen_lists(mss_transport::LIVE_FORMAT_CAPABILITY)
    }

    /// What to do about the screen's failed capture now; `Now` counts an attempt.
    pub fn capture_restart(&mut self, now: Instant) -> crate::capture_restart::Step {
        if !self.capture_restartable() {
            return crate::capture_restart::Step::Exhausted;
        }
        self.capture_restarts.step(now)
    }

    /// The screen hears Starting, not Failed, while its capture will be restarted.
    pub(super) fn capture_restart_pending(&self, now: Instant) -> bool {
        self.capture_restartable() && !self.capture_restarts.exhausted(now)
    }

    /// The same while a codec is left to step to: the step starts once the failure settled,
    /// and a failed step sets `live_media_error`.
    pub(super) fn codec_step_pending(&self) -> bool {
        self.media_failed_alone()
            && self.codec_source().is_some_and(|source| {
                !crate::codec_fallback::ladder(&source.video, &source.codecs).is_empty()
            })
    }

    /// Streamscope without a session producer.
    pub fn plain_gamescope(&self) -> bool {
        self.session_socket.is_none()
    }

    /// Whether the screen's receiver lists `capability`.
    pub fn screen_lists(&self, capability: &str) -> bool {
        self.lead_spec().is_some_and(|spec| {
            spec.capabilities
                .receiver_capabilities
                .iter()
                .any(|c| c == capability)
        })
    }

    /// The screen's own display in pixels, as its receiver lists it (`screen-<W>x<H>`).
    pub fn screen_size(&self) -> Option<(u32, u32)> {
        let spec = self.lead_spec()?;
        spec.capabilities
            .receiver_capabilities
            .iter()
            .find_map(|c| parse_screen(c))
    }

    /// What the screen's device asked to show (`max_*` of its capabilities) and the mode its
    /// stream runs at.
    pub fn screen_modes(&self) -> Option<(OutputMode, OutputMode)> {
        let spec = self.lead_spec()?;
        let mode = |width, height, fps| OutputMode { width, height, fps };
        let caps = &spec.capabilities;
        Some((
            mode(caps.max_width, caps.max_height, caps.max_fps),
            mode(spec.video.width, spec.video.height, spec.video.fps),
        ))
    }

    pub fn attachment_on(&self, connection: usize) -> bool {
        self.lead_spec()
            .is_some_and(|spec| spec.peer.stable_id() == connection)
    }

    pub fn live_context(
        &self,
        display: Option<(u32, u32)>,
    ) -> Option<(LiveContext, SessionChannel, u64)> {
        let spec = self.lead_spec()?;
        let channel = self.session_socket.as_ref()?.session_channel();
        let generation = channel.live_generation()?;
        Some((
            LiveContext {
                capture: LiveCapture::Gamescope,
                current: OutputMode {
                    width: spec.video.width,
                    height: spec.video.height,
                    fps: spec.video.fps,
                },
                display,
                producer_version: Some(2),
            },
            channel,
            generation,
        ))
    }

    pub fn live_producer_blocked(&self, generation: u64) -> bool {
        self.blocked_live_producer == Some(generation)
    }

    /// Acknowledged output could not follow the stream. Preserve the committed
    /// format and bar this producer even if the screen subsequently reattaches.
    pub fn block_live_producer(&mut self, generation: u64) {
        self.blocked_live_producer = Some(generation);
    }

    pub fn fail_live_media(&mut self) {
        self.live_media_error = Some("acknowledged game output could not be streamed".into());
        self.media_hold = None;
    }

    /// A codec change or fallback step could not restart the stream: the screen detaches.
    pub fn fail_codec_change(&mut self, reason: String) {
        self.live_media_error = Some(reason);
        // Held from now: the failure that started a fallback is not this one's clock.
        self.media_hold = None;
    }

    pub fn begin_live_media(&mut self, video: &VideoConfig) -> Result<LiveMediaRestart> {
        self.begin_replacement(video, None)
    }

    /// A replacement that failed took an epoch its screen never heard of. Giving it back lets
    /// the next one start at once, even before the failed worker is seen to have ended. Only
    /// for the holder of the live change slot: no other replacement is under way then.
    pub fn reuse_unpublished_epoch(&mut self) {
        if let Some(spec) = self.attachment_spec.as_mut() {
            spec.epoch = self.media_epoch;
        }
    }

    /// A live size change on an acknowledging compositor: the old capture leaves the node
    /// before its size changes, and the new one starts after (a consumer that cannot take
    /// the node's format fails the link, and with it the compositor's stream).
    pub fn begin_held_live_media(
        &mut self,
        video: &VideoConfig,
    ) -> Result<(LiveMediaRestart, HeldStart)> {
        let (retired_send, retired) = oneshot::channel();
        let (resume, resume_recv) = oneshot::channel();
        let hold = attachment::StartHold {
            retired: retired_send,
            resume: resume_recv,
        };
        let pending = self.begin_replacement(video, Some(hold))?;
        Ok((pending, HeldStart { retired, resume }))
    }

    fn begin_replacement(
        &mut self,
        video: &VideoConfig,
        hold: Option<attachment::StartHold>,
    ) -> Result<LiveMediaRestart> {
        let spec = self
            .attachment_spec
            .clone()
            .context("no active media attachment")?;
        // A replacement reserves an epoch before it produces a picture. Failure
        // before acceptance leaves media_epoch at the last delivered format.
        // Retire that failed worker and number the next one from media_epoch (receivers
        // take exactly epoch + 1), while keeping a healthy, unpublished worker exclusive.
        ensure!(
            matches!(self.tasks.as_slice(), [task]
                if spec.epoch == self.media_epoch || task.failed_unexpectedly()),
            "media replacement in progress"
        );
        if (video.codec, &video.encoder) != (spec.video.codec, &spec.video.encoder) {
            mygs_library::log::line(
                "video",
                &format!(
                    "media rebuild: {:?} {:?} to {:?} {:?}",
                    spec.video.codec, spec.video.encoder, video.codec, video.encoder
                ),
            );
        }
        // After a staged switch the new lead's own route takes the stream here.
        // Its receiver counts from its lane's epoch (`cut_over`), not the old lead's.
        let next = self.next_lead.as_deref().cloned();
        let lead = next.as_ref().map(|next| next.peer.stable_id());
        let mut base = next.unwrap_or(spec);
        if lead.is_none() {
            base.epoch = self.media_epoch;
        }
        let lane_epoch = base.epoch;
        let mut spec = replacement_spec(base, video)?;
        spec.gpu = self.gpu_capture;
        self.next_lead = None;
        // The new lead last heard its lane's epoch; a failed rebuild retries from there.
        self.media_epoch = lane_epoch;
        let retired = match lead {
            // Its lane ends with the old capture, without a close (`LiveMediaRestart::ready`).
            Some(lead) => {
                self.viewers.end_except(lead);
                Some(self.viewers.clone())
            }
            // shortcut: a live format change ends extra viewers (they join again); upgrade to
            // a stream.format event per viewer when shared play needs seamless changes.
            None => {
                self.viewers.clear();
                None
            }
        };
        spec.viewers = viewers::Hub::new(self.viewers.cursor.clone());
        self.viewers = spec.viewers.clone();
        // The lead keeps its cursor stream and its say in the separate cursor.
        self.viewers
            .attach_lead(spec.peer.stable_id(), cursor::capable(&spec.capabilities));
        let (task, mut pending) = start_replacement(spec.clone(), self.tasks.pop().unwrap(), hold);
        pending.retired = retired;
        self.tasks.push(task);
        self.attachment_spec = Some(spec);
        Ok(pending)
    }

    /// Start a replacement format after switching this attachment to system memory.
    pub fn begin_gpu_memory_rebuild(
        &mut self,
        video: &VideoConfig,
        reason: mss_capture::GpuFailureReason,
    ) -> Result<LiveMediaRestart> {
        let pending = self.begin_live_media(video)?;
        mss_capture::log_memory_fallback(reason.label());
        Ok(pending)
    }

    /// Accept the ready format under the host lock before delivery is ungated.
    pub fn accept_live_media(&mut self, format: StreamFormat) {
        let spec = self
            .attachment_spec
            .as_ref()
            .expect("live media attachment");
        debug_assert_eq!(spec.epoch, format.epoch);
        self.media_epoch = format.epoch;
        self.bitrate_feedback = spec.bitrate_feedback.clone();
        self.last_keyframe_request = None;
    }

    /// A receiver without a format subscription can retry before any video was delivered.
    pub fn can_retry_capture_in_place(&self) -> bool {
        self.first_picture_wait().is_some_and(|(sent, _)| !sent)
    }

    pub fn retry_capture_in_place(
        &mut self,
        video: VideoConfig,
        reason: mss_capture::GpuFailureReason,
    ) -> Result<()> {
        ensure!(self.can_retry_capture_in_place(), "video already sent");
        let spec = self.attachment_spec.as_mut().context("screen detached")?;
        let previous = self.tasks.pop().context("previous capture task missing")?;
        spec.video = video;
        spec.keyframe = Arc::default();
        spec.bitrate_feedback = spec
            .bitrate_feedback
            .take()
            .filter(|_| mss_capture::supports_live_bitrate(&spec.video));
        self.bitrate_feedback = spec.bitrate_feedback.clone();
        self.tasks
            .push(attachment::start(spec.clone(), Some(previous), None));
        mss_capture::log_memory_fallback(reason.label());
        Ok(())
    }

    /// Media-only restart for callers that exclusively own this running game.
    /// The stream host uses the split checkpoints to publish the event first.
    pub async fn restart_live_media(&mut self, video: &VideoConfig) -> Result<StreamFormat> {
        let mut pending = self.begin_live_media(video)?;
        let format = pending.ready().await?;
        self.accept_live_media(format);
        pending.release()?;
        Ok(format)
    }
}

#[cfg(test)]
mod tests {
    use super::super::output::tests::link;
    use super::*;
    use crate::live_settings::tests::Producer;
    use mss_capture::MetricsFeed;
    use serde_json::json;

    /// A game session around `process` in the compositor slot, without media unless `spec`.
    fn running_game(
        session: &str,
        process: OwnedProcess,
        controller: Controllers,
        spec: Option<&attachment::AttachmentSpec>,
    ) -> RunningGame {
        let compositor = GamescopeSession {
            process: process.into(),
            source: spec.map_or(VideoSource::TestPattern, |spec| spec.source.clone()),
            eis_socket: Default::default(),
            pts_origin: None,
            cursor: None,
            ready_events: None,
            nested_display: None,
            output_mode_ack: false,
        };
        let mut running = RunningGame::assemble(
            session.into(),
            "fixture-game".into(),
            compositor,
            PrivateAudioSink::fixture(),
            controller,
            String::new(),
            None,
        );
        running.pad_mouse = myinput::pad_mouse::PadMouse::new(false);
        running.pad_check = crate::pad_check::PadCheck::new(
            "/proc".into(),
            "/sys".into(),
            None,
            std::time::Instant::now(),
        );
        running.capture_clock = crate::CaptureClockMode::Common;
        let Some(spec) = spec else {
            return running;
        };
        running.gamescope_source = spec.source_hdr.clone();
        running.va_copied = spec.va_copied.clone();
        running.input_epoch = spec.epoch;
        running.media_epoch = spec.epoch;
        running.attachment_spec = Some(spec.clone());
        running.viewers = spec.viewers.clone();
        running.media_serial = spec.serial.clone();
        running.fec_enabled = spec.fec_enabled;
        running.limit_kbps = spec.limit_kbps;
        running.capture_clock = spec.clock;
        running
    }

    fn spawn(seconds: &str) -> Result<OwnedProcess> {
        CommandPlan {
            program: "/usr/bin/sleep".into(),
            args: vec![seconds.into()],
            pipewire: None,
        }
        .spawn()
    }

    /// The game's device-view helper, as the host holds it: a pidfd.
    fn game_view(child: &std::process::Child) -> std::os::fd::OwnedFd {
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id(), 0) } as i32;
        assert!(fd >= 0, "pidfd_open");
        unsafe { std::os::fd::FromRawFd::from_raw_fd(fd) }
    }

    /// `running_game` for session "2..." with live-restart controllers that log nowhere.
    fn live_game(
        process: OwnedProcess,
        spec: Option<&attachment::AttachmentSpec>,
    ) -> Result<RunningGame> {
        let session = "2".repeat(64);
        let controller = slots::tests::live_restart_controllers(
            &session,
            &"cd".repeat(32),
            &Default::default(),
        )?;
        Ok(running_game(&session, process, controller, spec))
    }

    /// A game with a screen attached, the connection's other end kept alive beside it.
    async fn bare_game(process: OwnedProcess) -> Result<(RunningGame, impl Sized)> {
        let screen = link().await?;
        let mut running = live_game(process, None)?;
        running.peer = Some(screen.host.clone());
        Ok((running, screen))
    }

    /// The lead left and a joined screen leads: keyboard, mouse and
    /// touch come from the new lead from its own first packet, the screen's feedback goes
    /// to it, and an attached device's controllers keep their seats and route.
    #[tokio::test]
    async fn a_promoted_lead_takes_the_screen_input_and_attached_pads_stay() -> Result<()> {
        let (mut running, _screen) = bare_game(spawn("5")?).await?;
        let session = running.session_id.clone();
        let packet = |sequence| myinput::InputEnvelope {
            session_id: session.clone(),
            sequence,
            state: InputState {
                controllers: vec![ControllerSnapshot {
                    slot: 1,
                    generation: 1,
                    state: ControllerState {
                        buttons: 1,
                        ..Default::default()
                    },
                }],
                ..Default::default()
            },
        };
        let mut old = packet(40);
        old.state.keyboard_keys = vec![30];
        old.state.mouse_buttons = 1;
        running.input(&old, Instant::now())?;
        assert_eq!(running.screen_desktop.keyboard_keys, [30]);
        assert_eq!(running.screen_desktop.mouse_buttons, 1);
        assert_eq!(running.controller.input_latency.sample_count(1), 1);
        let joined_link = link().await?;
        let joined = joined_link.host.clone();
        running.join_pads("laptop", 3, "fixture-game", &joined);
        running.release_lead(Some(joined.clone()));
        assert_eq!(running.controller.input_latency.sample_count(1), 0);
        let profile = myinput::mapping::Profile::keyboard_and_mouse();
        running.set_controller_layouts(serde_json::from_value(serde_json::json!({
            "default": profile,
        }))?)?;
        running.controller.screen_input(&packet(1).state, None)?;
        let desktop = running.controller.layout_desktop(&running.screen_desktop);
        assert_eq!(desktop.keyboard_keys, [57]);
        assert_eq!(desktop.mouse_buttons, 0);
        assert_eq!(
            running.peer.as_ref().map(quinn::Connection::stable_id),
            Some(joined.stable_id())
        );
        // A fresh count: the old lead's sequence does not fence the new lead.
        running.input(&packet(1), Instant::now())?;
        assert_eq!(running.controller.input_latency.sample_count(1), 1);
        assert!(running.input(&packet(1), Instant::now()).is_err());
        assert_eq!(running.controller.input_latency.sample_count(1), 1);
        assert!(running.attached.contains_key("laptop"));
        Ok(())
    }

    /// Play here staged on the running stream: the new screen gets the
    /// lead's stream in the session's input epoch beside a joined screen, and at cutover it
    /// leads: the old lead's held input is released and the joined screen keeps its lane.
    #[tokio::test]
    async fn a_staged_screen_leads_at_cutover_and_a_joined_screen_keeps_watching() -> Result<()> {
        let links = [link().await?, link().await?, link().await?];
        let [old, joined, new] = links.each_ref().map(|link| link.host.clone());
        let (spec, _) = attachment::fixture_spec(old.clone(), 7);
        let session = "2".repeat(64);
        let log: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let controller = slots::tests::live_restart_controllers(&session, &"cd".repeat(32), &log)?;
        let mut running = running_game(&session, spawn("5")?, controller, Some(&spec));
        running.peer = Some(old.clone());
        // The media epoch moved on after a live format change; input keeps the session's.
        running.input_epoch = 99;
        let ip = links[0].server.local_addr()?.ip();
        let caps = crate::ClientCapabilities::default();
        running
            .watch(joined.stable_id(), &joined, ip, &caps)
            .await?;
        let (watching, _first) = running.stage_lead(new.stable_id(), &new, ip, &caps).await?;
        assert_eq!(
            watching.epoch, 99,
            "a lead reads its epoch from the session id"
        );
        assert_eq!(running.viewers.epoch_of(joined.stable_id()), Some(7));
        // Released with their replies, both take part in the shared rate.
        running.start_viewer(joined.stable_id(), 7);
        running.start_staged(new.stable_id());
        assert_eq!(running.viewers.rate_lanes().len(), 2);
        let released = |log: &std::sync::Mutex<Vec<String>>| {
            log.lock()
                .unwrap()
                .iter()
                .filter(|event| event.ends_with(":release"))
                .count()
        };
        let before = released(&log);
        running.cut_over(new.stable_id(), new.clone(), Default::default(), false);
        assert!(released(&log) > before, "the old lead's pads are released");
        // A lead-left handover: the shared rate carries the encoder's target over.
        assert!(!running.viewers.has_original_lead());
        assert_eq!(
            running.peer.as_ref().map(quinn::Connection::stable_id),
            Some(new.stable_id())
        );
        assert!(running.viewer_on(joined.stable_id()));
        assert!(running.viewer_on(new.stable_id()));
        // With a joined screen watching, the game keeps its format: no rebuild ends its lane.
        assert!(!crate::screen_switch::resize_after_cutover(
            running.lead_pending(),
            running.viewers()
        ));
        Ok(())
    }

    /// TV to laptop (device run, 5 December 2026): a take-over that wants 1920x1080 stages
    /// on the TV's 2560x1440 stream when its report names what it decodes, not the size it
    /// wants, and after the cut the one rebuild takes the laptop's 1920x1080.
    #[tokio::test]
    async fn a_take_over_wanting_a_smaller_screen_stages_then_takes_its_size() -> Result<()> {
        let links = [link().await?, link().await?];
        let [tv, laptop] = links.each_ref().map(|link| link.host.clone());
        let (mut spec, _) = attachment::fixture_spec(tv.clone(), 7);
        spec.video.codec = VideoCodec::Hevc;
        (spec.video.width, spec.video.height, spec.video.fps) = (2560, 1440, 60);
        let mut running = live_game(spawn("5")?, Some(&spec))?;
        running.peer = Some(tv.clone());
        running.tasks = vec![attachment::start(spec.clone(), None, None)];
        let report = |limit: Option<(u32, u32, u32)>| crate::receiver_caps::DecoderReport {
            codec: VideoCodec::Hevc,
            ten_bit: false,
            max_width: limit.map(|l| l.0),
            max_height: limit.map(|l| l.1),
            max_fps: limit.map(|l| l.2),
            hardware: Some(true),
        };
        let mut caps = crate::ClientCapabilities {
            codecs: vec![VideoCodec::Hevc],
            audio_codecs: vec![spec.audio_codec],
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            decoders: Some(vec![report(Some((1920, 1080, 60)))]),
            ..Default::default()
        };
        let (video, audio, channels) = running.viewer_format().context("format")?;
        // The probed mode sent as the decoder's limit refuses the stage (the device run).
        assert!(!viewers::accepts(&caps, &video, audio, channels));
        // A take-over reports what it decodes, or none: the wanted size stays in `max_*`.
        caps.decoders = Some(vec![report(None)]);
        assert!(viewers::accepts(&caps, &video, audio, channels));
        let ip = links[0].server.local_addr()?.ip();
        running
            .stage_lead(laptop.stable_id(), &laptop, ip, &caps)
            .await?;
        running.cut_over(
            laptop.stable_id(),
            laptop.clone(),
            Default::default(),
            false,
        );
        let (device, current) = running.screen_modes().context("screen")?;
        assert_eq!((device.width, device.height), (1920, 1080));
        assert_eq!((current.width, current.height), (2560, 1440));
        let mut video = spec.video.clone();
        (video.width, video.height) = (device.width, device.height);
        let _pending = running.begin_live_media(&video)?;
        let attached = running.attachment_spec.as_ref().context("attachment")?;
        assert_eq!(attached.peer.stable_id(), laptop.stable_id());
        assert_eq!((attached.video.width, attached.video.height), (1920, 1080));
        Ok(())
    }

    /// After a staged switch to a screen that wants another size, the one rebuild takes the
    /// new lead's shape and moves the stream onto its own route with its capabilities, so
    /// its rate control and live settings work; the old lead's route is left.
    #[tokio::test]
    async fn the_rebuild_after_a_staged_switch_takes_the_new_leads_route_and_shape() -> Result<()> {
        let links = [link().await?, link().await?];
        let [old, new] = links.each_ref().map(|link| link.host.clone());
        let (spec, _) = attachment::fixture_spec(old.clone(), 7);
        let mut running = live_game(spawn("5")?, Some(&spec))?;
        running.peer = Some(old.clone());
        running.tasks = vec![attachment::start(spec.clone(), None, None)];
        // An earlier live change moved the media epoch past the session's input epoch.
        running.media_epoch = 8;
        running
            .attachment_spec
            .as_mut()
            .context("attachment")?
            .epoch = 8;
        let laptop = crate::ClientCapabilities {
            max_width: 1920,
            max_height: 1200,
            max_fps: 60,
            adaptive_bitrate: true,
            ..Default::default()
        };
        let ip = links[0].server.local_addr()?.ip();
        running
            .stage_lead(new.stable_id(), &new, ip, &laptop)
            .await?;
        running.cut_over(new.stable_id(), new.clone(), Default::default(), false);
        assert!(crate::screen_switch::resize_after_cutover(
            running.lead_pending(),
            running.viewers()
        ));
        // Follow sees the new lead's screen before the rebuild.
        assert!(running.attachment_on(new.stable_id()));
        assert!(!running.attachment_on(old.stable_id()));
        let (device, current) = running.screen_modes().context("screen")?;
        assert_eq!((device.width, device.height), (1920, 1200));
        assert_eq!((current.width, current.height), (1920, 1080));
        let mut video = spec.video.clone();
        (video.width, video.height) = (1920, 1200);
        // A rebuild that cannot start leaves the new lead waiting on its lane.
        let refused = VideoConfig {
            width: 15,
            ..video.clone()
        };
        assert!(running.begin_live_media(&refused).is_err());
        assert!(running.lead_pending());
        assert!(running.viewer_on(new.stable_id()));
        let old_hub = running.viewers.clone();
        let mut pending = running.begin_live_media(&video)?;
        // The new lead's lane runs on in the old hub until the old capture has stopped.
        assert!(old_hub.contains(new.stable_id()));
        let _ = pending.ready().await;
        assert_eq!(old_hub.len(), 0, "the old hub's lane is dropped");
        let attached = running.attachment_spec.as_ref().context("attachment")?;
        assert_eq!(attached.peer.stable_id(), new.stable_id());
        assert_eq!(attached.capabilities.max_height, 1200);
        assert_eq!((attached.video.width, attached.video.height), (1920, 1200));
        // The new lead's lane ran in the input epoch (7): its next format is 8, not 9.
        assert_eq!(attached.epoch, 8);
        // Until it is accepted, a retry numbers from the lane's epoch too.
        assert_eq!(running.media_epoch, 7);
        assert!(
            attached.bitrate_feedback.is_some(),
            "Automatic follows its link"
        );
        assert!(!running.lead_pending());
        // It is the screen now, not a lane: its reports drive its own route.
        assert!(!running.viewer_on(new.stable_id()));
        Ok(())
    }

    /// BioShock on the TV: Streamscope's stream died when the 4K capture was
    /// still linked as its node became 1080p. A held replacement reports the old capture
    /// stopped, starts nothing until resumed, and a dropped resume withdraws it.
    #[tokio::test]
    async fn a_held_replacement_starts_only_when_resumed() -> Result<()> {
        let screen = link().await?;
        let tv = screen.host.clone();
        let (spec, _) = attachment::fixture_spec(tv.clone(), 7);
        let mut running = live_game(spawn("5")?, Some(&spec))?;
        running.peer = Some(tv.clone());
        running.tasks = vec![attachment::start(spec.clone(), None, None)];
        let mut video = spec.video.clone();
        (video.width, video.height) = (1280, 720);
        let (mut pending, held) = running.begin_held_live_media(&video)?;
        tokio::time::timeout(Duration::from_secs(5), held.retired)
            .await
            .context("the old capture stops")??;
        assert!(
            tokio::time::timeout(Duration::from_millis(300), pending.ready())
                .await
                .is_err(),
            "nothing starts before resume"
        );
        assert!(
            running.begin_live_media(&video).is_err(),
            "a live replacement is exclusive"
        );
        drop(held.resume);
        let ended = tokio::time::timeout(Duration::from_secs(5), pending.ready())
            .await
            .context("a withdrawn start ends")?;
        assert!(ended.is_err());
        // A failed attempt leaves no gap: the receiver takes exactly the next epoch.
        assert_eq!(running.media_epoch, 7);
        let mut retry = running.begin_live_media(&spec.video)?;
        let format = retry.ready().await?;
        assert_eq!(format.epoch, 8);
        running.accept_live_media(format);
        retry.release()?;
        assert_eq!(running.media_epoch, 8);
        Ok(())
    }

    /// Phone to this host's own screen: the self-stream's rate after the cut and
    /// after the resize is the fixed loopback rate at the new size, with no adaptive steps, and
    /// the phone's own Maximum bitrate no longer applies; the host's still does.
    #[tokio::test]
    async fn a_switch_to_the_self_stream_takes_the_loopback_rate_at_every_size() -> Result<()> {
        let links = [link().await?, link().await?];
        let [phone, own] = links.each_ref().map(|link| link.host.clone());
        let (mut spec, _) = attachment::fixture_spec(phone.clone(), 7);
        (spec.video.width, spec.video.height, spec.video.fps) = (2412, 1080, 60);
        spec.video.bitrate_kbps = 22_506;
        spec.limit_kbps = Some(30_000);
        spec.bitrate_feedback = Some(bitrate::Feedback::new(None));
        let mut running = live_game(spawn("5")?, Some(&spec))?;
        running.peer = Some(phone.clone());
        running.tasks = vec![attachment::start(spec.clone(), None, None)];
        let caps = crate::ClientCapabilities {
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            adaptive_bitrate: true,
            ..Default::default()
        };
        let ip = links[0].server.local_addr()?.ip();
        running.stage_lead(own.stable_id(), &own, ip, &caps).await?;
        let host_limit = crate::quality::StreamLimits::from_prefs(200, "none");
        running.cut_over(own.stable_id(), own.clone(), host_limit, true);
        let next = running.next_lead.as_deref().context("next lead")?;
        assert!(next.loopback_rate && next.bitrate_feedback.is_none());
        assert_eq!(next.limit_kbps, Some(200_000));
        assert_eq!(
            next.video.bitrate_kbps,
            bitrate::loopback_kbps(&next.video, Some(200_000))
        );
        let mut video = spec.video.clone();
        (video.width, video.height) = (1920, 1080);
        let mut pending = running.begin_live_media(&video)?;
        let _ = pending.ready().await;
        let attached = running.attachment_spec.as_ref().context("attachment")?;
        assert!(attached.bitrate_feedback.is_none(), "no adaptive steps");
        assert_eq!(
            attached.video.bitrate_kbps,
            bitrate::loopback_kbps(&attached.video, Some(200_000))
        );
        assert!(attached.video.bitrate_kbps > bitrate::restart_kbps(&attached.video, None));
        Ok(())
    }

    /// The capture worker died mid-stream after Play here and the game closed:
    /// now the screen hears Starting, the capture restarts on a new epoch, later failures
    /// back off, and only when the restarts run out does the screen see Failed.
    #[tokio::test]
    async fn a_failed_capture_restarts_and_the_screen_stays() -> Result<()> {
        use crate::capture_restart::{BACKOFF, Step};
        let screen = link().await?;
        let host = screen.host.clone();
        let (mut spec, starts) = attachment::fixture_spec(host.clone(), 7);
        spec.capabilities.receiver_capabilities =
            vec![mss_transport::LIVE_FORMAT_CAPABILITY.into()];
        let mut running = live_game(spawn("30")?, Some(&spec))?;
        running.peer = Some(host);
        running.tasks = vec![attachment::start(spec.clone(), None, None)];
        let t0 = Instant::now();
        let mut at = t0;
        for (attempt, wait) in BACKOFF.into_iter().enumerate() {
            running.tasks[0].failed.store(true, Ordering::Release);
            assert_eq!(running.media_state(), crate::MediaState::Starting);
            at += wait;
            if attempt > 0 {
                let early = at - Duration::from_millis(1);
                assert_eq!(running.capture_restart(early), Step::Wait);
            }
            assert_eq!(running.capture_restart(at), Step::Now);
            let video = running
                .attachment_spec
                .as_ref()
                .context("spec")?
                .video
                .clone();
            let mut pending = running.begin_live_media(&video)?;
            let format = pending.ready().await?;
            running.accept_live_media(format);
            pending.release()?;
            assert_eq!(format.epoch, 8 + attempt as u64);
        }
        assert_eq!(starts.load(Ordering::Acquire), 1 + BACKOFF.len());
        running.tasks[0].failed.store(true, Ordering::Release);
        assert_eq!(running.capture_restart(at), Step::Exhausted);
        let codecs = |running: &mut RunningGame, list: &[mss_media::VideoCodec]| {
            let spec = running.attachment_spec.as_mut().unwrap();
            spec.video.codec = mss_media::VideoCodec::Hevc;
            spec.capabilities.codecs = list.to_vec();
        };
        // The host still has a codec to step to once the failure settled: a screen that heard
        // Failed would leave before that.
        codecs(&mut running, &[mss_media::VideoCodec::H264]);
        assert_eq!(running.media_state(), crate::MediaState::Starting);
        codecs(&mut running, &[]);
        assert_eq!(running.media_state(), crate::MediaState::Failed);
        // A step that failed was the last one.
        codecs(&mut running, &[mss_media::VideoCodec::H264]);
        running.fail_codec_change("codec fallback failed".into());
        assert_eq!(running.media_state(), crate::MediaState::Failed);
        running.compositor.process.shutdown().await?;
        Ok(())
    }

    /// The owner quit Tricky Towers from its menu: the capture worker ended before the host
    /// saw the game's compositor exit, and the stream closed as a failure.
    #[tokio::test]
    async fn capture_that_ends_as_the_game_quits_ends_the_game_not_the_stream() -> Result<()> {
        let mut game = std::process::Command::new("/usr/bin/true").spawn()?;
        let (mut running, _screen) = bare_game(spawn("1")?).await?;
        running.game_view = Some(game_view(&game));
        game.wait()?;
        running.fail_codec_change("native capture worker ended".into());
        let t0 = Instant::now();
        assert_eq!(running.settled_media_failure(t0), None);
        // Past the running game's window: the game has exited, its compositor may follow.
        assert_eq!(running.settled_media_failure(t0 + GAME_END_WINDOW), None);
        tokio::time::timeout(Duration::from_secs(5), async {
            while running.compositor.process.try_wait().unwrap().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        assert_eq!(running.settled_media_failure(t0 + GAME_EXIT_LIMIT), None);
        assert!(running.tick()?, "the session ends as Game ended");
        Ok(())
    }

    /// The guard records the end before its cleanup, while the device view still runs: the
    /// hold waits for the compositor, and the recorded end is what the session reports.
    #[tokio::test]
    async fn a_recorded_game_end_holds_the_failure_and_names_the_end() -> Result<()> {
        let mut game = std::process::Command::new("/usr/bin/sleep")
            .arg("60")
            .spawn()?;
        let (mut running, _screen) = bare_game(spawn("60")?).await?;
        running.game_view = Some(game_view(&game));
        let dir = tempfile::tempdir()?;
        let request = dir.path().join("launch-request-x.json");
        running.exit_file = Some(crate::game_exit::outcome_path(&request));
        assert_eq!(running.known_game_end(), None);
        let declared = crate::game_exit::EndReason {
            reason: mss_transport::CloseReason::GameExitedWithError,
            message: Some("The build is missing. Run setup again.".into()),
        };
        crate::game_exit::write_end(&request, &declared, Some(120), None)?;
        running.fail_codec_change("native capture worker ended".into());
        let t0 = Instant::now();
        assert_eq!(running.settled_media_failure(t0 + GAME_END_WINDOW), None);
        assert_eq!(
            running.settled_media_failure(t0 + GAME_EXIT_LIMIT + Duration::from_secs(60)),
            None,
            "a cloud sync after a recorded end is not a stream failure"
        );
        assert_eq!(running.known_game_end(), Some(declared));
        assert!(
            running.exit_file.is_some(),
            "close still removes a late file"
        );
        game.kill()?;
        game.wait()?;
        running.compositor.process.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn capture_that_fails_while_the_game_runs_is_a_stream_failure() -> Result<()> {
        let mut game = std::process::Command::new("/usr/bin/sleep")
            .arg("60")
            .spawn()?;
        let (mut running, _screen) = bare_game(spawn("60")?).await?;
        running.game_view = Some(game_view(&game));
        let failure = || Some("native capture worker ended".to_owned());
        running.fail_codec_change("native capture worker ended".into());
        let t0 = Instant::now();
        assert_eq!(running.settled_media_failure(t0), None);
        assert_eq!(
            running.settled_media_failure(t0 + Duration::from_secs(1)),
            None
        );
        assert_eq!(
            running.settled_media_failure(t0 + GAME_END_WINDOW),
            failure()
        );
        // A failure reported after a fallback step waits its own window.
        running.fail_codec_change("native capture worker ended".into());
        let t1 = t0 + GAME_END_WINDOW;
        assert_eq!(running.settled_media_failure(t1), None);
        assert_eq!(
            running.settled_media_failure(t1 + GAME_END_WINDOW),
            failure()
        );
        // A recovered stream clears the hold.
        running.live_media_error = None;
        assert_eq!(running.settled_media_failure(t1), None);
        assert!(running.media_hold.is_none());
        assert!(!running.tick()?);
        game.kill()?;
        game.wait()?;
        running.compositor.process.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn only_a_gpu_failure_triggers_a_streamscope_memory_restart() -> Result<()> {
        let (mut running, _screen) = bare_game(spawn("60")?).await?;
        let peer = running.peer.as_ref().unwrap().clone();
        let (mut spec, _) = attachment::fixture_spec(peer, 1);
        spec.gpu = true;
        spec.capabilities
            .receiver_capabilities
            .push(mss_transport::CAPTURE_FALLBACK_CAPABILITY.into());
        running.attachment_spec = Some(spec.clone());
        running.tasks = vec![attachment::start(spec, None, None)];
        running.gpu_capture = true;
        running.reset_capture_status();
        assert_eq!(
            running.capture_status_due(),
            Some(json!({"type":"capture.status","state":"waiting"}))
        );
        assert!(running.capture_status_due().is_none());
        running.first_picture.since = Some(Instant::now() - capture_fallback::FIRST_PICTURE_LIMIT);
        assert!(running.first_picture_overdue().is_some());
        assert!(running.take_gpu_fallback(false).is_none());
        assert_eq!(running.reported_capture(), "compositor_gpu");

        let reason = mss_capture::GpuFailureReason::BridgeOpen;
        *running.tasks[0].gpu_failure.lock().unwrap() = Some(reason);
        assert_eq!(running.take_gpu_fallback(false).unwrap().1, reason);
        assert!(!running.attachment_spec.as_ref().unwrap().gpu);
        assert_eq!(running.reported_capture(), "compositor");
        assert!(running.take_gpu_fallback(false).is_none());
        running.tasks.pop().unwrap().join_stop().await?;
        running.compositor.process.shutdown().await?;
        Ok(())
    }

    /// A Steam core game whose first picture is overdue: one that never reached Steam did not
    /// start (the host then closes it, no fallback, no grace); one that did keeps the fallbacks.
    #[tokio::test]
    async fn an_overdue_first_picture_of_a_game_that_never_reached_steam_means_not_started()
    -> Result<()> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let (mut running, _screen) = bare_game(spawn("60")?).await?;
        let peer = running.peer.as_ref().unwrap().clone();
        running.attachment_spec = Some(attachment::fixture_spec(peer, 1).0);
        running.first_picture.since = Some(Instant::now() - capture_fallback::FIRST_PICTURE_LIMIT);
        let (input, requests) = tokio::io::duplex(4096);
        let (mut replies, output) = tokio::io::duplex(4096);
        let core = tokio::spawn(async move {
            let mut requests = tokio::io::BufReader::new(requests);
            for running in [true, false] {
                let mut line = String::new();
                requests.read_line(&mut line).await.unwrap();
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(request["payload"]["appId"], 620);
                let reply = json!({"id":request["id"],"ok":true,"result":{"running":running}});
                replies
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
            (requests, replies)
        });
        running.steam_runtime = Some(mygs_store_steam::standalone::Runtime::over(
            Box::new(input),
            Box::new(output),
        ));
        // Confirmed at launch: nothing to ask.
        assert!(!running.never_reached_steam().await);
        // The game's own program runs (Rayman-like, never running in Steam): the fallbacks go
        // on and the core is not asked.
        let proc = tempfile::tempdir()?;
        let dir = proc.path().join("11");
        std::fs::create_dir(&dir)?;
        std::fs::write(dir.join("stat"), "11 (Game.exe) S 10 11 11 0")?;
        std::fs::write(dir.join("cmdline"), b"C:\\games\\Game.exe\0")?;
        running.steam_program = Some(crate::game_program::ProgramStart::new(
            proc.path(),
            10,
            Some("Game.exe".into()),
        ));
        running.steam_app_unconfirmed = Some(620);
        assert!(!running.never_reached_steam().await);
        assert!(running.steam_runtime.as_ref().unwrap().usable());
        running.steam_program = None;
        // Running in Steam: the fallbacks go on.
        running.steam_app_unconfirmed = Some(620);
        assert!(!running.never_reached_steam().await);
        assert_eq!(running.steam_app_unconfirmed, None);
        running.steam_app_unconfirmed = Some(620);
        assert!(running.never_reached_steam().await);
        // Asked once per game.
        assert!(!running.never_reached_steam().await);
        // A core already out of step (here the abandoned one) is not asked: the fallbacks go on.
        running.steam_app_unconfirmed = Some(620);
        assert!(!running.never_reached_steam().await);
        core.await?;
        // A core that stops answering the check cannot sync this game's saves: with no window
        // the game ends as not started instead of playing on over a dead core.
        let (input, _requests) = tokio::io::duplex(4096);
        let (_replies, output) = tokio::io::duplex(4096);
        running.steam_runtime = Some(mygs_store_steam::standalone::Runtime::over(
            Box::new(input),
            Box::new(output),
        ));
        running.steam_app_unconfirmed = Some(620);
        assert!(running.never_reached_steam().await);
        running.compositor.process.shutdown().await?;
        Ok(())
    }

    fn gpu_fallback_fixture(receiver: &str) -> String {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "runtime::runtime_live::tests::gpu_fallback_after_first_picture_child",
                "--nocapture",
            ])
            .env("MYGS_GPU_FALLBACK_FIXTURE", receiver)
            .output()
            .unwrap();
        let log = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{log}");
        log
    }

    #[test]
    fn unsubscribed_receiver_after_first_picture_keeps_gpu_without_fallback_log() {
        let log = gpu_fallback_fixture("unsubscribed");
        assert!(!log.contains("MyGS capture fallback"));
    }

    #[test]
    fn subscribed_receiver_after_first_picture_starts_memory_rebuild_and_logs_once() {
        let log = gpu_fallback_fixture("subscribed");
        assert_eq!(
            log.lines()
                .filter(|line| line.contains("MyGS capture fallback"))
                .count(),
            1
        );
        assert!(log.contains(
            "MyGS capture fallback from=streamscope-gpu to=streamscope-memory reason=frame-import"
        ));
    }

    #[tokio::test]
    async fn gpu_fallback_after_first_picture_child() -> Result<()> {
        let Some(receiver) = std::env::var_os("MYGS_GPU_FALLBACK_FIXTURE") else {
            return Ok(());
        };
        let (mut running, _screen) = bare_game(spawn("60")?).await?;
        let peer = running.peer.as_ref().unwrap().clone();
        let (mut spec, starts) = attachment::fixture_spec(peer, 1);
        spec.gpu = true;
        spec.video.encoder = Encoder::Nvenc;
        spec.media_route.sent_frames().record(1, 0);
        running.media_epoch = spec.epoch;
        running.attachment_spec = Some(spec.clone());
        running.tasks = vec![attachment::start(spec, None, None)];
        running.gpu_capture = true;
        running.reset_capture_status();
        let reason = mss_capture::GpuFailureReason::FrameImport;
        *running.tasks[0].gpu_failure.lock().unwrap() = Some(reason);
        tokio::time::timeout(Duration::from_secs(3), async {
            while !running.tasks[0].ready.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(!running.can_retry_capture_in_place());

        if receiver == "subscribed" {
            let (mut video, reported_reason) = running
                .take_gpu_fallback(true)
                .context("missing GPU fallback")?;
            assert_eq!(reported_reason, reason);
            assert_eq!(video.encoder, Encoder::Auto);
            video.encoder = Encoder::Software;
            let mut pending = running.begin_gpu_memory_rebuild(&video, reason)?;
            let format = pending.ready().await?;
            assert_eq!(format.epoch, 2);
            running.accept_live_media(format);
            pending.release()?;
            assert_eq!(running.reported_capture(), "compositor");
            assert!(!running.attachment_spec.as_ref().unwrap().gpu);
            assert!(running.take_gpu_fallback(true).is_none());
            assert_eq!(starts.load(Ordering::Acquire), 2);
        } else {
            assert!(running.take_gpu_fallback(false).is_none());
            let video = running.attachment_spec.as_ref().unwrap().video.clone();
            assert!(running.retry_capture_in_place(video, reason).is_err());
            assert_eq!(running.reported_capture(), "compositor_gpu");
            let spec = running.attachment_spec.as_ref().unwrap();
            assert!(spec.gpu);
            assert_eq!(spec.epoch, 1);
            assert_eq!(spec.video.encoder, Encoder::Nvenc);
            assert_eq!(starts.load(Ordering::Acquire), 1);
        }
        running.tasks.pop().unwrap().join_stop().await?;
        running.compositor.process.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn live_restart_reuses_connection_and_keeps_input_while_replacing_media() -> Result<()> {
        const IO_TIMEOUT: Duration = Duration::from_secs(2);

        let screen = link().await?;
        let (client, host) = (screen.device.clone(), screen.host.clone());
        let connection = host.stable_id();
        let session = "1".repeat(64);
        let instance = "fixture-game";
        let initial_epoch = epoch_for_session(&session)?;
        let (mut spec, starts) = attachment::fixture_spec(host.clone(), initial_epoch);
        spec.video_transport = crate::VideoTransport::Udp;
        spec.pacing = true;
        let offer = spec
            .media_route
            .negotiate(screen.server.local_addr()?.ip(), spec.video_transport)
            .await
            .context("missing media offer")?;
        let media = UdpMediaClient::connect(
            (client.remote_address().ip(), offer.port).into(),
            offer.token,
        )
        .await?;
        tokio::time::timeout(IO_TIMEOUT, async {
            while !matches!(spec.media_route.current(), MediaSink::Udp { .. }) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        // The same owned-process slot holds the guardian on a real launch.
        let process = CommandPlan {
            program: "/usr/bin/sleep".into(),
            args: vec!["60".into()],
            pipewire: None,
        }
        .spawn()?;
        let guardian_pid = process.id().context("fixture process missing")?;
        let mut producer = Producer::bind(2, MetricsFeed::bind_metrics);
        let raw_identity = "ab".repeat(32);
        let pad_events = Default::default();
        let controller =
            slots::tests::live_restart_controllers(&session, &raw_identity, &pad_events)?;
        let mut running = running_game(&session, process, controller, Some(&spec));
        running.session_socket = Some(producer.feed.clone());
        running.tasks = vec![attachment::start(spec.clone(), None, None)];
        running.peer = Some(host.clone());
        let seats = || 0..MAX_CONTROLLER_SLOTS as u8;
        let seat_records: Vec<_> = seats()
            .map(|seat| running.controller.seat_record(seat))
            .collect();
        assert_eq!(running.controller.seats_of(&Holder::Screen), [0, 1]);
        assert_eq!(
            running.controller.raw_identity().as_deref(),
            Some(raw_identity.as_str())
        );
        let roster = running.controller.roster();

        let input = |sequence| InputEnvelope {
            session_id: session.clone(),
            sequence,
            state: InputState {
                controllers: vec![ControllerSnapshot {
                    slot: 1,
                    generation: 1,
                    state: ControllerState {
                        buttons: 1,
                        ..Default::default()
                    },
                }],
                ..Default::default()
            },
        };
        let before_input = Instant::now();
        running.input(&input(1), Instant::now())?;
        pad_events.lock().unwrap().clear();

        running.open_native_feedback(&host).await?;
        let lane = running
            .native_feedback
            .as_ref()
            .context("fixture feedback lane missing")?;
        let feedback_task = lane.task.id();
        assert!(lane.sender.try_send(&[2, 1])?);
        let stream = tokio::time::timeout(IO_TIMEOUT, client.accept_uni()).await??;
        let mut feedback = NativeHidReader::new(stream, initial_epoch).await?;
        assert_eq!(feedback.next().await?.unwrap().sequence, 0);

        let previous_task = running.tasks[0].task.abort_handle();
        tokio::time::timeout(IO_TIMEOUT, async {
            while starts.load(Ordering::Acquire) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await?;

        let video = VideoConfig {
            width: 1280,
            height: 720,
            fps: 30,
            ..spec.video
        };
        let mut pending = running.begin_live_media(&video)?;
        let format = pending.ready().await?;
        running.accept_live_media(format);
        let (written, receipt) = oneshot::channel();
        let (result, published) = tokio::join!(pending.release_after_format(receipt), async {
            // Hold the writer receipt while ready media is waiting for publication.
            assert!(
                tokio::time::timeout(Duration::from_millis(25), media.recv(&mut [0; 8]))
                    .await
                    .is_err()
            );
            let mut send = host.open_uni().await?;
            write_event_json(&mut send, &format).await?;
            send.finish()?;
            written
                .send(())
                .expect("restart stopped waiting for the format write");
            let mut recv = tokio::time::timeout(IO_TIMEOUT, client.accept_uni()).await??;
            let seen: StreamFormat = read_event_json(&mut recv).await?;
            assert!(
                recv.read_chunk(1, true).await?.is_none(),
                "more than one format"
            );
            assert!(
                producer.packet(100).is_none(),
                "media-only restart queued producer traffic such as session.state"
            );
            Ok::<_, anyhow::Error>(seen)
        });
        assert!(result.is_ok(), "{result:?}");
        let format = published?;
        assert_eq!(
            (format.epoch, format.width, format.height, format.fps),
            (initial_epoch + 1, 1280, 720, 30)
        );
        // A receiver without live-format-v1 keeps today's event and gets no codec change.
        assert_eq!((format.codec, format.hdr), (None, None));
        assert!(running.codec_source().is_none());
        let mut marker = [0; 8];
        assert_eq!(
            tokio::time::timeout(IO_TIMEOUT, media.recv(&mut marker)).await??,
            Some(8)
        );
        assert_eq!(marker, format.epoch.to_be_bytes());
        let replacement = running.attachment_spec.as_ref().unwrap();
        assert_eq!(replacement.video_transport, crate::VideoTransport::Udp);
        assert!(replacement.pacing);
        assert!(running.attachment_on(connection));
        assert_eq!(running.peer.as_ref().unwrap().stable_id(), connection);
        assert_eq!(running.instance_id, instance);
        assert_eq!(running.compositor.process.id(), Some(guardian_pid));
        assert!(running.compositor.process.try_wait()?.is_none());
        assert_eq!(running.session_id, session);
        assert_eq!(running.input_epoch, initial_epoch);
        assert_eq!(running.media_epoch, initial_epoch + 1);
        assert_eq!(starts.load(Ordering::Acquire), 2);
        assert_eq!(running.tasks.len(), 1);
        assert!(previous_task.is_finished());
        assert_ne!(running.tasks[0].task.id(), previous_task.id());
        assert_eq!(running.controller.roster(), roster);
        assert_eq!(
            seats()
                .map(|seat| running.controller.seat_record(seat))
                .collect::<Vec<_>>(),
            seat_records
        );
        assert_eq!(
            running.controller.raw_identity().as_deref(),
            Some(raw_identity.as_str())
        );
        assert!(
            pad_events.lock().unwrap().is_empty(),
            "restart touched the controller devices"
        );

        // Keep both the replay fence and the already active lease on the live tracker.
        assert!(running.input(&input(1), Instant::now()).is_err());
        assert!(
            running
                .tracker
                .clone()
                .expire(
                    before_input + Duration::from_secs(1),
                    Duration::from_millis(250)
                )
                .is_some()
        );
        running.input(&input(2), Instant::now())?;
        let lane = running
            .native_feedback
            .as_ref()
            .context("restart removed feedback lane")?;
        assert_eq!(lane.task.id(), feedback_task);
        assert!(lane.sender.try_send(&[2, 2])?);
        let report = tokio::time::timeout(IO_TIMEOUT, feedback.next())
            .await??
            .unwrap();
        assert_eq!((report.sequence, report.report), (1, vec![2, 2]));

        // No request stream (including Launch, Resume or Stream) crossed the existing connection.
        let (host_request, client_request) = tokio::join!(
            tokio::time::timeout(Duration::from_millis(25), host.accept_bi()),
            tokio::time::timeout(Duration::from_millis(25), client.accept_bi()),
        );
        assert!(host_request.is_err() && client_request.is_err());
        running.tasks.pop().unwrap().join_stop().await?;
        running.compositor.process.shutdown().await?;
        Ok(())
    }
}

/// `screen-<W>x<H>` with sides from 320 to 8192.
fn parse_screen(capability: &str) -> Option<(u32, u32)> {
    let (width, height) = capability.strip_prefix("screen-")?.split_once('x')?;
    let side = |text: &str| {
        text.parse::<u32>()
            .ok()
            .filter(|n| (320..=8192).contains(n))
    };
    Some((side(width)?, side(height)?))
}

#[cfg(test)]
mod screen_tests {
    #[test]
    fn a_screen_capability_is_two_real_sides() {
        assert_eq!(super::parse_screen("screen-3840x2160"), Some((3840, 2160)));
        assert_eq!(super::parse_screen("screen-2412x1080"), Some((2412, 1080)));
        for bad in [
            "screen-0x0",
            "screen-3840",
            "screens-3840x2160",
            "screen-99999x2160",
        ] {
            assert_eq!(super::parse_screen(bad), None, "{bad}");
        }
    }
}
