//! Cancellable attachment setup owns media resources without borrowing the host lock.
use super::*;
#[derive(Clone)]
pub(super) struct AttachmentSpec {
    pub source: VideoSource,
    pub video: VideoConfig,
    /// A manual rate read as the wire total; `video.bitrate_kbps` is its picture share.
    pub wire_total: Option<u32>,
    /// Automatic's maximum never drops below the host's default rate.
    pub default_kbps: u32,
    pub audio_server: String,
    pub audio_sink: String,
    /// `audio_server` is the user's own sound server, not the owned graph.
    pub user_audio: bool,
    pub clock: crate::CaptureClockMode,
    pub audio_codec: mss_audio::AudioCodec,
    pub audio_layout: mss_audio::AudioLayout,
    pub audio_plan: crate::AudioPlan,
    pub peer: quinn::Connection,
    pub epoch: u64,
    pub fec_enabled: bool,
    pub video_transport: crate::VideoTransport,
    pub pacing: bool,
    pub burst_pacing: bool,
    /// The lower of `hosting.max_bitrate` and the device's `streaming.max_bitrate`, in kbps;
    /// the adaptive maximum never passes it.
    pub limit_kbps: Option<u32>,
    /// The host's own self-stream on Automatic: `bitrate::loopback_kbps`, no adaptive steps.
    pub loopback_rate: bool,
    pub media_route: MediaRoute,
    pub bitrate_feedback: Option<bitrate::Feedback>,
    pub source_hdr: Arc<std::sync::atomic::AtomicU8>,
    /// Filled once the capture backend exists; read by the input path.
    pub keyframe: Arc<std::sync::Mutex<Option<mss_capture::KeyframeRequester>>>,
    /// Extra viewers fed from this attachment's packets.
    pub viewers: super::viewers::Hub,
    /// The session's frame timeline; kept across live media restarts.
    pub timeline: Arc<super::timeline::Timeline>,
    pub gpu: bool,
    pub va_copied: Arc<AtomicBool>,
    pub capabilities: crate::ClientCapabilities,
    pub route: Option<crate::route_bitrate::Route>,
    /// Serialize worker setup and cleanup on the owned media graph.
    pub serial: Arc<tokio::sync::Mutex<()>>,
    #[cfg(test)]
    pub fixture: Option<Arc<std::sync::atomic::AtomicUsize>>,
}
pub(super) struct DeliveryGate {
    pub deadline: tokio::time::Instant,
    pub ready: oneshot::Sender<()>,
    pub delivery: oneshot::Receiver<()>,
    /// A live size change: the new capture starts only once the old one has left the node
    /// and the compositor holds the new size.
    pub hold: Option<StartHold>,
}

/// The replacement's side of a held start: `retired` once the old capture stopped, then it
/// waits for `resume`. A dropped `resume` withdraws the replacement.
pub(super) struct StartHold {
    pub retired: oneshot::Sender<()>,
    pub resume: oneshot::Receiver<()>,
}

/// Audio on the user's own server runs on another clock than the owned graph's video, so
/// that capture is a separate-clock one; every stream session keeps the shared clock.
/// The encoder's starting target, once per attachment: the rate a stream runs at is otherwise
/// only visible through later steps.
fn target_line(video: &mss_media::VideoConfig, loopback: bool, adaptive: bool) -> String {
    let rate = if loopback {
        "loopback"
    } else if adaptive {
        "adaptive"
    } else {
        "fixed"
    };
    format!(
        "MyGS encoder target kbps={} {}x{}@{} {:?} hdr={} rate={rate}",
        video.bitrate_kbps, video.width, video.height, video.fps, video.codec, video.hdr
    )
}

#[test]
fn the_encoder_target_names_its_rate_kind() {
    let video = mss_media::VideoConfig {
        bitrate_kbps: 95548,
        ..mss_media::VideoConfig::default()
    };
    assert_eq!(
        target_line(&video, true, false),
        format!(
            "MyGS encoder target kbps=95548 {}x{}@{} {:?} hdr={} rate=loopback",
            video.width, video.height, video.fps, video.codec, video.hdr
        )
    );
    assert!(target_line(&video, false, true).ends_with("rate=adaptive"));
    assert!(target_line(&video, false, false).ends_with("rate=fixed"));
}

fn audio_clock(user_audio: bool) -> mss_capture::CaptureOptions {
    mss_capture::CaptureOptions {
        user_audio,
        allow_receive_clock_approximation: user_audio,
        ..Default::default()
    }
}

#[cfg(test)]
#[test]
fn only_user_audio_captures_on_separate_clocks() {
    let stream = audio_clock(false);
    assert!(!stream.user_audio && !stream.allow_receive_clock_approximation);
    let local = audio_clock(true);
    assert!(local.user_audio && local.allow_receive_clock_approximation);
}

async fn ready_to_send(gate: &mut Option<DeliveryGate>, ready: &AtomicBool) -> Result<()> {
    if let Some(gate) = gate.take() {
        gate.ready
            .send(())
            .map_err(|_| anyhow::anyhow!("live media change cancelled"))?;
        gate.delivery
            .await
            .context("live media format was not published")?;
    }
    ready.store(true, Ordering::Release);
    Ok(())
}

// None means a fresh connection may be attempted within the same deadline.
async fn try_live_capture<T>(
    deadline: tokio::time::Instant,
    attempt: impl Future<Output = Result<T>>,
    retry: impl FnOnce(&anyhow::Error),
) -> Result<Option<T>> {
    const RETRY_DELAY: Duration = Duration::from_millis(100);
    let error = match tokio::time::timeout_at(deadline, attempt)
        .await
        .context("live capture recovery deadline elapsed")?
    {
        Err(error)
            if error.is::<OwnedVideoUnavailable>() || error.is::<tokio::time::error::Elapsed>() =>
        {
            error
        }
        result => return result.map(Some),
    };
    let next = tokio::time::Instant::now() + RETRY_DELAY;
    if next >= deadline {
        return Err(error).context("live capture recovery deadline elapsed");
    }
    retry(&error);
    tokio::time::sleep_until(next).await;
    Ok(None)
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn live_capture_retries_until_the_owned_video_returns() {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut retries = Vec::new();
    for detail in ["node missing", "link lost"] {
        let packets = try_live_capture(
            deadline,
            std::future::ready(Err::<&str, _>(OwnedVideoUnavailable(detail.into()).into())),
            |error| retries.push(error.to_string()),
        )
        .await
        .unwrap();
        assert_eq!(packets, None);
    }
    let picture = try_live_capture(deadline, std::future::ready(Ok("first picture")), |_| {
        panic!("ready capture must not retry");
    })
    .await
    .unwrap();
    assert_eq!(picture, Some("first picture"));
    assert_eq!(retries, ["node missing", "link lost"]);
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn live_capture_stops_retrying_at_the_readiness_deadline() {
    let began = tokio::time::Instant::now();
    let budget = Duration::from_millis(250);
    let deadline = began + budget;
    let retry = try_live_capture(
        deadline,
        async {
            tokio::time::timeout(Duration::from_millis(50), std::future::pending::<()>())
                .await
                .context("capture worker stalled before first video/audio")
        },
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(retry, None);
    let error = try_live_capture::<()>(deadline, std::future::pending(), |_| {})
        .await
        .unwrap_err();
    assert_eq!(began.elapsed(), budget);
    assert_eq!(error.to_string(), "live capture recovery deadline elapsed");
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn live_capture_does_not_retry_an_invalid_owned_target() {
    let error = try_live_capture(
        tokio::time::Instant::now() + Duration::from_secs(10),
        std::future::ready(Err::<(), _>(anyhow::anyhow!(
            "owned video identity changed"
        ))),
        |_| panic!("identity errors are terminal"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "owned video identity changed");
}

async fn blocking_setup<T: Send + 'static>(
    serial: &Arc<tokio::sync::OwnedMutexGuard<()>>,
    setup: impl FnOnce() -> T + Send + 'static,
) -> Result<T, tokio::task::JoinError> {
    // A cancelled join drops the blocking task's output on that task. Drop the
    // capture before releasing the fence, including when setup was cancelled.
    let serial = serial.clone();
    let (output, _serial) = tokio::task::spawn_blocking(move || (setup(), serial)).await?;
    Ok(output)
}

#[cfg(test)]
#[tokio::test]
async fn cancelled_capture_setup_holds_attachment_lock_until_blocking_work_exits() {
    let serial = Arc::new(tokio::sync::Mutex::new(()));
    let guard = Arc::new(serial.clone().lock_owned().await);
    let (started, entered) = oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let task = tokio::spawn(async move {
        blocking_setup(&guard, move || {
            started.send(()).unwrap();
            blocked.recv().unwrap();
        })
        .await
    });
    entered.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let still_held = serial.try_lock().is_err();
    release.send(()).unwrap();
    assert!(
        still_held,
        "another attachment entered during cancelled setup"
    );
    drop(serial.lock().await);
}

#[derive(Default)]
struct Resources {
    video: Option<OwnedProcess>,
    audio: Option<OwnedProcess>,
    clocked: Option<mss_capture::ClockedCapture>,
}
impl Resources {
    async fn run(
        &mut self,
        spec: &AttachmentSpec,
        serial: &Arc<tokio::sync::OwnedMutexGuard<()>>,
        ready: &AtomicBool,
        gate: &mut Option<DeliveryGate>,
    ) -> Result<()> {
        #[cfg(test)]
        if let Some(starts) = &spec.fixture {
            starts.fetch_add(1, Ordering::AcqRel);
            let restarting = gate.is_some();
            ready_to_send(gate, ready).await?;
            if restarting {
                spec.media_route
                    .current()
                    .send(spec.epoch.to_be_bytes().to_vec().into())
                    .await?;
            }
            return std::future::pending().await;
        }

        if spec.clock == crate::CaptureClockMode::Common {
            let deadline = gate.as_ref().and_then(|gate| {
                matches!(spec.source, VideoSource::OwnedPipeWire { .. }).then_some(gate.deadline)
            });
            let (first_video, latest_audio, dropped_video) = if let Some(deadline) = deadline {
                loop {
                    let packets = try_live_capture(
                        deadline,
                        async {
                            self.stop_clocked(serial.clone()).await?;
                            self.start_clocked(spec, serial).await?;
                            // Leave time to reap a worker that stalls and connect again.
                            tokio::time::timeout(
                                Duration::from_secs(3),
                                first_clocked_packets(self.clocked.as_mut().unwrap(), spec),
                            )
                            .await
                            .context("capture worker stalled before first video/audio")?
                        },
                        |error| {
                            mygs_library::log::line(
                                "video",
                                &format!("live capture retry epoch={}: {error:#}", spec.epoch),
                            );
                        },
                    )
                    .await?;
                    if let Some(packets) = packets {
                        break packets;
                    }
                }
            } else {
                self.start_clocked(spec, serial).await?;
                first_clocked_packets(self.clocked.as_mut().unwrap(), spec).await?
            };
            let capture = self.clocked.as_mut().unwrap();
            // Frames after the first key frame were dropped while audio started, so the
            // next ones reference pictures the receiver never got: start a fresh key frame.
            if dropped_video > 0
                && let Some(requester) = capture.keyframe_requester()
            {
                let _ = requester.request();
            }
            let control = capture.bitrate_control();
            if spec.bitrate_feedback.is_some() {
                ensure!(
                    control.is_some(),
                    "Selected encoder requires a fixed video bitrate"
                );
            }
            let pacer = spec.pacing.then(|| FramePacing {
                pacer: if spec.burst_pacing {
                    Pacer::new(spec.video.fps)
                } else {
                    Pacer::half_frame(spec.video.fps)
                },
                initial_kbps: spec.video.bitrate_kbps,
                bitrate: control.clone(),
            });
            let skip_cache_pts = first_video
                .as_ref()
                .filter(|_| dropped_video > 0)
                .map(|packet| packet.pts_ns);
            mygs_library::log::line(
                "video",
                &target_line(
                    &spec.video,
                    spec.loopback_rate,
                    spec.bitrate_feedback.is_some(),
                ),
            );
            spec.viewers
                .configure(spec.video.codec, spec.video.bitrate_kbps, skip_cache_pts);
            ready_to_send(gate, ready).await?;
            spec.timeline.start(spec.epoch, spec.video.fps);
            let mut tee = viewers::Tee {
                source: CapturePackets {
                    capture,
                    initial: first_video.into_iter().chain(latest_audio).collect(),
                },
                hub: spec.viewers.clone(),
                replay_pending: false,
                keyframe: || {
                    if let Some(requester) = spec.keyframe.lock().ok().and_then(|k| k.clone()) {
                        let _ = requester.request();
                    }
                },
            };
            // The producer outlives the lead while joined screens remain.
            let media = async {
                let sent = viewers::until_lead_gone(
                    &spec.viewers,
                    send_clocked_packets(
                        &mut tee,
                        &spec.media_route,
                        spec.epoch,
                        spec.audio_codec,
                        spec.audio_layout,
                        spec.audio_plan,
                        spec.fec_enabled,
                        fec_policy::audio(&spec.capabilities, spec.fec_enabled),
                        pacer.as_ref(),
                        spec.timeline.clone(),
                    ),
                )
                .await;
                viewers::outlive_lead(sent, &mut tee).await
            };
            tokio::select! {
                result = media => result,
                result = bitrate::run_attachment(spec, control) => result,
            }
        } else {
            verify_encoder_for(spec.video.encoder.clone(), spec.video.codec)
                .await
                .context("selected encoder/codec unavailable")?;
            self.video = Some(spawn_video(&spec.source, &spec.video)?);
            let mut video = self
                .video
                .as_mut()
                .unwrap()
                .take_stdout()
                .context("video encoder stdout missing")?;
            let mut first_video = vec![0; 1128];
            let count = video.read(&mut first_video).await?;
            ensure!(count > 0, "capture/encoder ended before first video");
            first_video.truncate(count);
            let video = std::io::Cursor::new(first_video).chain(video);
            if spec.audio_plan.off {
                ready_to_send(gate, ready).await?;
                send_legacy_video(video, spec).await?;
                anyhow::bail!("video producer ended");
            }
            self.audio = Some(spawn_audio_capture_on(
                &spec.audio_server,
                &spec.audio_sink,
            )?);
            let mut audio = self
                .audio
                .as_mut()
                .unwrap()
                .take_stdout()
                .context("audio capture stdout missing")?;
            let mut first_audio = vec![0; 960];
            let count = read_chunk(&mut audio, &mut first_audio).await?;
            ensure!(
                count == 960,
                "audio capture ended before first complete PCM unit"
            );
            let audio = std::io::Cursor::new(first_audio).chain(audio);
            ready_to_send(gate, ready).await?;
            tokio::select! {
             result=send_legacy_video(video,spec)=>{result?;anyhow::bail!("video producer ended");},
             result=send_media(audio,&spec.media_route,MediaSendConfig{kind:MediaKind::Audio,epoch:spec.epoch,chunk:960,ivf:false,fec_enabled:spec.fec_enabled,audio_codec:spec.audio_codec})=>{result?;anyhow::bail!("audio producer ended");},
            }
        }
    }
    async fn start_clocked(
        &mut self,
        spec: &AttachmentSpec,
        serial: &Arc<tokio::sync::OwnedMutexGuard<()>>,
    ) -> Result<()> {
        // Starting validates the owned target with pw-dump and polls; keep it off the
        // async workers.
        let (source, video) = (spec.source.clone(), spec.video.clone());
        let (audio_server, audio_sink) = (spec.audio_server.clone(), spec.audio_sink.clone());
        let options = mss_capture::CaptureOptions {
            audio_channels: spec.audio_layout.channels() as u8,
            gpu: spec.gpu,
            va_copied: Some(spec.va_copied.clone()),
            source_hdr: Some(spec.source_hdr.clone()),
            ..audio_clock(spec.user_audio)
        };
        self.clocked = Some(
            blocking_setup(serial, move || {
                mss_capture::ClockedCapture::start_with_options(
                    &source,
                    &video,
                    &audio_server,
                    &audio_sink,
                    options,
                )
            })
            .await?
            .context("start shared-clock capture")?,
        );
        if let Ok(mut slot) = spec.keyframe.lock() {
            *slot = self.clocked.as_ref().unwrap().keyframe_requester();
        }
        Ok(())
    }

    async fn stop_clocked(&mut self, serial: Arc<tokio::sync::OwnedMutexGuard<()>>) -> Result<()> {
        // GStreamer can block while leaving PLAYING. Keep the feed fence with
        // the cleanup even if the async join reaches its deadline.
        if let Some(mut capture) = self.clocked.take() {
            tokio::task::spawn_blocking(move || {
                let _serial = serial;
                capture.stop()
            })
            .await??;
        }
        Ok(())
    }

    async fn shutdown(mut self, serial: Arc<tokio::sync::OwnedMutexGuard<()>>) -> Result<()> {
        let video = self.video.take();
        let audio = self.audio.take();
        let capture = self.stop_clocked(serial);
        let close = |process: Option<OwnedProcess>| async move {
            if let Some(mut process) = process {
                process.shutdown().await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let (capture, video, audio) = tokio::join!(capture, close(video), close(audio));
        capture.and(video).and(audio)
    }
}

async fn first_clocked_packets(
    capture: &mut mss_capture::ClockedCapture,
    spec: &AttachmentSpec,
) -> Result<(
    Option<mss_capture::CapturePacket>,
    Option<mss_capture::CapturePacket>,
    u32,
)> {
    let mut first_video = None;
    let mut latest_audio = None;
    let mut dropped_video = 0u32;
    // With audio off the capture still runs; its audio is dropped unsent.
    while first_video.is_none() || (latest_audio.is_none() && !spec.audio_plan.off) {
        let packet = capture
            .recv()
            .await?
            .context("common capture ended before its first video/audio")?;
        ensure!(
            packet.pts_ns <= MAX_PTS_NS,
            "capture timestamp outside supported range"
        );
        match packet.kind {
            mss_capture::CaptureKind::Video => {
                if first_video.is_none() {
                    first_video = Some(packet);
                } else {
                    dropped_video += 1;
                    mss_media::diagnostics::event(
                        || serde_json::json!({"stage":"startup_video_drop","epoch":spec.epoch,"pts_ns":packet.pts_ns}),
                        None,
                    );
                }
            }
            mss_capture::CaptureKind::Audio => latest_audio = Some(packet),
        }
    }
    Ok((first_video, latest_audio, dropped_video))
}

pub(super) fn start(
    spec: AttachmentSpec,
    previous: Option<MediaTask>,
    mut gate: Option<DeliveryGate>,
) -> MediaTask {
    let keyframe = spec.keyframe.clone();
    let (stop, stopped) = oneshot::channel();
    let failed = Arc::new(AtomicBool::new(false));
    let ready = Arc::new(AtomicBool::new(false));
    let error = Arc::new(std::sync::Mutex::new(None));
    let gpu_failure = Arc::new(std::sync::Mutex::new(None));
    let gpu_reason = gpu_failure.clone();
    let disconnected = Arc::new(AtomicBool::new(false));
    let peer_lost = disconnected.clone();
    let failure = failed.clone();
    let readiness = ready.clone();
    let reason = error.clone();
    let task = tokio::spawn(async move {
        let mut stopped = stopped;
        let hold = gate.as_mut().and_then(|gate| gate.hold.take());
        let setup = async {
            if let Some(previous) = previous {
                previous.join_stop().await.context("stop previous media")?;
            }
            if let Some(hold) = hold {
                let _ = hold.retired.send(());
                tokio::select! {
                    biased;
                    _ = &mut stopped => return Ok(false),
                    resume = hold.resume => resume.context("live change withdrawn")?,
                }
            }
            Ok::<_, anyhow::Error>(true)
        };
        let result = match setup.await {
            Ok(false) => return Ok(()),
            Ok(true) => {
                let serial = tokio::select! {
                    biased;
                    _ = &mut stopped => return Ok(()),
                    serial = spec.serial.clone().lock_owned() => Arc::new(serial),
                };
                let mut resources = Resources::default();
                let result = tokio::select! {
                    biased;
                    _ = &mut stopped => None,
                    result = resources.run(&spec, &serial, &readiness, &mut gate) => Some(result),
                };
                if let Some(result) = result {
                    if let Err(error) = &result
                        && let Some(gpu) = error.downcast_ref::<mss_capture::GpuFailure>()
                    {
                        *gpu_reason.lock().unwrap() = Some(gpu.reason);
                    }
                    record_failure(&result, &peer_lost, &failure, &reason);
                }
                drop(gate);
                mss_media::trace_cleanup_boundary("attachment.cleanup_begin");
                let cleanup = resources.shutdown(serial).await;
                mss_media::trace_cleanup_boundary("attachment.cleanup_end");
                cleanup
            }
            Err(error) => {
                record_failure(&Err(error), &peer_lost, &failure, &reason);
                Ok(())
            }
        };
        result.inspect_err(|error| {
            mygs_library::log::line("host", &format!("MyGS media cleanup: {error:#}"));
        })
    });
    MediaTask {
        stop: Some(stop),
        task,
        failed,
        disconnected,
        ready,
        error,
        gpu_failure,
        kind: MediaKind::Video,
        keyframe,
    }
}

fn record_failure(
    result: &Result<()>,
    disconnected: &AtomicBool,
    failed: &AtomicBool,
    reason: &std::sync::Mutex<Option<String>>,
) {
    if result.as_ref().err().is_some_and(is_peer_disconnect) {
        // Connection ownership/grace is advanced by serve_connection's EOF path.
        disconnected.store(true, Ordering::Release);
    } else {
        let message = match result {
            Ok(()) => "media producer ended".to_owned(),
            Err(error) => format!("{error:#}"),
        };
        if let Ok(mut stored) = reason.lock() {
            *stored = Some(message.chars().take(512).collect());
        }
        failed.store(true, Ordering::Release);
        mygs_library::log::line("host", &format!("MyGS media attachment failed: {message}"));
    }
}

pub(super) async fn send_legacy_video(
    video: impl tokio::io::AsyncRead + Unpin,
    spec: &AttachmentSpec,
) -> Result<()> {
    send_media(
        video,
        &spec.media_route,
        MediaSendConfig {
            kind: MediaKind::Video,
            epoch: spec.epoch,
            chunk: if spec.fec_enabled { 940 } else { 1128 },
            ivf: spec.video.codec == VideoCodec::Av1,
            fec_enabled: spec.fec_enabled,
            audio_codec: mss_audio::AudioCodec::RawPcm,
        },
    )
    .await
}

#[cfg(test)]
pub(super) fn fixture_spec(
    peer: quinn::Connection,
    epoch: u64,
) -> (AttachmentSpec, Arc<std::sync::atomic::AtomicUsize>) {
    let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let spec = AttachmentSpec {
        source: VideoSource::TestPattern,
        video: VideoConfig {
            width: 1920,
            height: 1080,
            ..VideoConfig::default()
        },
        wire_total: None,
        default_kbps: 0,
        audio_server: String::new(),
        audio_sink: String::new(),
        user_audio: false,
        clock: crate::CaptureClockMode::Common,
        audio_codec: mss_audio::AudioCodec::RawPcm,
        audio_layout: Default::default(),
        audio_plan: Default::default(),
        media_route: MediaRoute::quic(peer.clone()),
        peer,
        epoch,
        fec_enabled: false,
        video_transport: crate::VideoTransport::Quic,
        pacing: false,
        burst_pacing: true,
        limit_kbps: None,
        loopback_rate: false,
        bitrate_feedback: None,
        source_hdr: Arc::default(),
        keyframe: Arc::default(),
        viewers: Default::default(),
        timeline: Arc::default(),
        gpu: false,
        va_copied: Arc::default(),
        capabilities: crate::ClientCapabilities::default(),
        route: None,
        serial: Arc::default(),
        fixture: Some(starts.clone()),
    };
    (spec, starts)
}

pub(super) fn is_peer_disconnect(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<quinn::ConnectionError>().is_some()
            || matches!(
                cause.downcast_ref::<quinn::SendDatagramError>(),
                Some(quinn::SendDatagramError::ConnectionLost(_))
            )
    })
}
#[cfg(test)]
mod classification_tests {
    use super::*;
    #[test]
    fn peer_loss_is_not_capture_failure_and_error_strings_cannot_spoof_it() {
        let error = anyhow::Error::new(quinn::SendDatagramError::ConnectionLost(
            quinn::ConnectionError::LocallyClosed,
        ))
        .context("media write");
        assert!(is_peer_disconnect(&error));
        assert!(!is_peer_disconnect(&anyhow::anyhow!(
            "ConnectionLost: real encoder ended"
        )));
        assert!(!is_peer_disconnect(
            &std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "capture EOF").into()
        ));
    }

    /// The flags `record_failure` leaves: failed, disconnected, and the stored reason.
    fn recorded(result: &Result<()>) -> (bool, bool, Option<String>) {
        let (disconnected, failed) = (AtomicBool::new(false), AtomicBool::new(false));
        let reason = std::sync::Mutex::new(None);
        record_failure(result, &disconnected, &failed, &reason);
        let reason = reason.into_inner().unwrap();
        (
            failed.load(Ordering::Acquire),
            disconnected.load(Ordering::Acquire),
            reason,
        )
    }

    #[tokio::test]
    async fn capture_end_is_failure_but_peer_loss_is_a_disconnect() -> Result<()> {
        let config = MediaSendConfig {
            kind: MediaKind::Video,
            epoch: 7,
            chunk: 1128,
            ivf: false,
            fec_enabled: false,
            audio_codec: mss_audio::AudioCodec::RawPcm,
        };
        let producer_ended = (true, false, Some("media producer ended".to_owned()));
        assert_eq!(recorded(&Ok(())), producer_ended);
        let (failed, disconnected, _) = recorded(&Err(anyhow::anyhow!("encoder ended")));
        assert!(failed && !disconnected);
        let link = crate::runtime::output::tests::link().await?;
        let route = MediaRoute::quic(link.host.clone());
        let (failed, disconnected, _) =
            recorded(&send_media(tokio::io::empty(), &route, config).await);
        assert!(failed && !disconnected, "capture EOF is a failure");
        link.device.close(0u32.into(), b"test complete");
        link.host.closed().await;
        let lost = send_media(std::io::Cursor::new(vec![1; 1128]), &route, config).await;
        assert_eq!(
            recorded(&lost),
            (false, true, None),
            "a lost peer keeps owner grace instead of a capture failure"
        );
        Ok(())
    }
}
