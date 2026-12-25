//! A streamed launch held while a store update runs: MyGS's update job before the
//! launch, or the store's client applying the update when the game starts. Only a receiver
//! that asked for update progress is held; it allows the hold's frames and time on top.
use super::*;
use mss_transport::LAUNCH_UPDATE_FRAMES;

/// While a store update holds the launch, a frame at most this long after the last: under the
/// per-frame limits of both receivers (15 s here, 20 s on Android).
pub const UPDATE_HEARTBEAT: Duration = Duration::from_secs(12);
/// How often the hold reads the update's progress.
const UPDATE_POLL: Duration = Duration::from_secs(2);
/// An update whose bytes did not move for this long has stopped: Steam writes its manifest
/// every few seconds while it downloads or stages, and a launch that waits on a stuck update
/// longer only delays the refusal.
pub const UPDATE_STALL: Duration = Duration::from_secs(60);
/// The time a receiver that asked for update progress allows on top of its preparation.
pub const CLIENT_UPDATE_LIMIT: Duration = Duration::from_secs(15 * 60);
/// The longest hold for MyGS's update job, its planning included. It holds the host lock, so a
/// longer update is refused with `update-required` while the job keeps running.
pub const JOB_HOLD_LIMIT: Duration = Duration::from_secs(3 * 60);
/// The host refuses this long before a receiver's own preparation limit: the desktop receiver
/// counts from its process start, a little before the first frame.
const UPDATE_MARGIN: Duration = Duration::from_secs(30);

/// A launch holds for a store update only for a receiver that takes the hold's frames and
/// limits (launch-update-progress-v1); other receivers keep the launch they had.
pub fn holds_for_update(stages: bool, game_ready_progress: bool, update_progress: bool) -> bool {
    stages && game_ready_progress && update_progress
}

/// What a launch held for a store update does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldStep {
    /// Tell the receiver the launch still prepares.
    Heartbeat,
    /// The update ended, or the game's window showed: startup and its limits begin now.
    Done,
    /// No bytes moved for `UPDATE_STALL`.
    Stalled,
    /// The receiver's update frames or the hold's time limit would run out.
    TooLong,
}

/// One hold: when its next frame is due and whether the update still moves.
struct UpdateHold {
    bytes: Option<(Option<u64>, Option<u64>, Option<u64>)>,
    moved: Instant,
    next_frame: Instant,
    until: Instant,
    frames_left: usize,
    /// The update's last progress, for the next frame.
    last: Option<f64>,
}

impl UpdateHold {
    /// A hold whose last frame went out at `now`.
    fn new(now: Instant, until: Instant, frames_left: usize) -> Self {
        Self {
            bytes: None,
            moved: now,
            next_frame: now + UPDATE_HEARTBEAT,
            until,
            frames_left,
            last: None,
        }
    }

    /// After a read of the update.
    fn step(
        &mut self,
        now: Instant,
        update: Option<&JobProgress>,
        shown: bool,
    ) -> Option<HoldStep> {
        let Some(update) = update.filter(|_| !shown) else {
            return Some(HoldStep::Done);
        };
        self.last = fraction(update);
        let bytes = Some((update.done, update.total, update.fraction.map(f64::to_bits)));
        // The stall counts only while bytes download: from the first reported bytes until the
        // last. Queued, planning, fetching metadata and the work after the download wait
        // within `CLIENT_UPDATE_LIMIT` alone.
        let downloading = matches!((update.done, update.total), (Some(done), Some(total)) if done > 0 && done < total);
        if self.bytes != bytes || !downloading {
            self.bytes = bytes;
            self.moved = now;
        }
        if now >= self.moved + UPDATE_STALL {
            return Some(HoldStep::Stalled);
        }
        self.due(now)
    }

    /// A frame when one is due, scheduled from the last one written.
    fn due(&mut self, now: Instant) -> Option<HoldStep> {
        if now < self.next_frame {
            return None;
        }
        if self.frames_left == 0 || now >= self.until {
            return Some(HoldStep::TooLong);
        }
        self.frames_left -= 1;
        self.next_frame = now + UPDATE_HEARTBEAT;
        Some(HoldStep::Heartbeat)
    }
}

/// An update's progress, 0 to 1: its fraction, or its bytes.
fn fraction(update: &JobProgress) -> Option<f64> {
    let fraction = update
        .fraction
        .or_else(|| match (update.done, update.total) {
            (Some(done), Some(total)) if total > 0 => Some(done as f64 / total as f64),
            _ => None,
        })?;
    fraction.is_finite().then(|| fraction.clamp(0.0, 1.0))
}

fn is_update_required(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<mygs_store_contract::StoreError>()
        .is_some_and(|e| e.code == mygs_store_contract::codes::UPDATE_REQUIRED)
}

/// The refusal of a held launch whose update did not finish.
pub fn update_unfinished(step: HoldStep) -> anyhow::Error {
    mygs_library::log::line("launch", &format!("store update hold ended: {step:?}"));
    mygs_store_contract::StoreError::new(
        mygs_store_contract::ErrorCategory::Conflict,
        mygs_store_contract::codes::UPDATE_REQUIRED,
        "The game's update did not finish.",
    )
    .into()
}

/// The refusal of a launch whose MyGS update outlasted `JOB_HOLD_LIMIT`: the job keeps running.
pub fn update_still_running() -> anyhow::Error {
    mygs_library::log::line("launch", "store update hold ended: the job still runs");
    let code = mygs_store_contract::codes::UPDATE_STILL_RUNNING;
    crate::launch_resolver::launch_refusal(code)
        .expect("a launch refusal")
        .into()
}

impl Reporter {
    /// The frames this launch sent so far.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Holds the launch for MyGS's update job: heartbeats while `start` plans it, then the
    /// job's progress (`poll`) until it ends, within `JOB_HOLD_LIMIT`. `true` when a job held
    /// the launch. Ends when the receiver disconnects (`closed`).
    pub async fn hold_for_job<
        J: Clone,
        F: std::future::Future<Output = Result<Option<JobProgress>>>,
    >(
        &mut self,
        stream: &mut impl FrameSink,
        closed: impl std::future::Future<Output = ()>,
        start: impl std::future::Future<Output = Option<J>>,
        mut poll: impl FnMut(J) -> F,
    ) -> Result<bool> {
        let held = async {
            let until = Instant::now() + JOB_HOLD_LIMIT;
            tokio::pin!(start);
            let mut heartbeat = tokio::time::interval(HEARTBEAT);
            heartbeat.tick().await;
            let job = loop {
                tokio::select! {
                    job = &mut start => break job,
                    _ = heartbeat.tick() => {
                        if Instant::now() >= until {
                            return Err(update_still_running());
                        }
                        // No progress yet: most launches have no update to plan.
                        self.write(stream, Phase::Preparing).await?;
                    }
                }
            };
            let Some(job) = job else {
                return Ok(false);
            };
            match self.hold(stream, until, None, || poll(job.clone())).await {
                Err(error) if Instant::now() >= until && is_update_required(&error) => {
                    Err(update_still_running())
                }
                held => held.map(|()| true),
            }
        };
        tokio::select! {
            _ = closed => anyhow::bail!("launch requester disconnected"),
            held = held => held,
        }
    }

    /// After the game's process started: a launch whose store's client applies the game's
    /// update stays in preparation until it ends (`poll`) or the game's window shows, then says
    /// startup. Returns when startup began, where its limits start.
    pub async fn start_after_update<
        F: std::future::Future<Output = Result<Option<JobProgress>>>,
    >(
        &mut self,
        stream: &mut impl FrameSink,
        closed: impl std::future::Future<Output = ()>,
        shown: Option<tokio::sync::watch::Receiver<mss_media::GameReadyState>>,
        poll: impl FnMut() -> F,
    ) -> Result<Instant> {
        // Before the receiver's limit: its preparation and the time it allows on top.
        let first = self.first_frame.unwrap_or_else(Instant::now);
        let until =
            first + crate::admission::PREPARATION_DEADLINE + CLIENT_UPDATE_LIMIT - UPDATE_MARGIN;
        tokio::select! {
            _ = closed => anyhow::bail!("launch requester disconnected"),
            held = self.hold(stream, until, shown, poll) => held?,
        }
        self.starting(stream).await?;
        Ok(Instant::now())
    }

    /// Runs `operation` while telling the receiver the launch still prepares, as preparation
    /// does: after a hold, the receiver waits within its per-frame limit.
    pub async fn preparing<T>(
        &mut self,
        stream: &mut impl FrameSink,
        closed: impl std::future::Future<Output = ()>,
        operation: impl std::future::Future<Output = T>,
    ) -> Result<T> {
        tokio::pin!(operation);
        tokio::pin!(closed);
        let mut heartbeat = tokio::time::interval(HEARTBEAT);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        heartbeat.tick().await;
        loop {
            tokio::select! {
                _ = &mut closed => anyhow::bail!("launch requester disconnected"),
                result = &mut operation => return Ok(result),
                _ = heartbeat.tick() => self.write(stream, Phase::Preparing).await?,
                _ = self.changed() => self.write(stream, Phase::Preparing).await?,
            }
        }
    }

    /// The launch's admission (`operation`). A receiver that takes preparation frames
    /// (`stream`) hears them while it waits: after an update hold, or while a background Cloud
    /// retry yields the host (up to 30 s), within its per-frame limit.
    pub async fn admitting<T>(
        &mut self,
        stream: Option<&mut impl FrameSink>,
        closed: impl std::future::Future<Output = ()>,
        operation: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        match stream {
            Some(stream) => self.preparing(stream, closed, operation).await?,
            None => tokio::select! {
                _ = closed => anyhow::bail!("launch requester disconnected"),
                result = operation => result,
            },
        }
    }

    /// Holds in Preparing while the update runs: a frame as the hold starts, then one at most
    /// `UPDATE_HEARTBEAT` after the last, a slow read included. Ends with `update-required`
    /// when the update stops or takes too long, or with the update's own failure.
    async fn hold<F: std::future::Future<Output = Result<Option<JobProgress>>>>(
        &mut self,
        stream: &mut impl FrameSink,
        until: Instant,
        shown: Option<tokio::sync::watch::Receiver<mss_media::GameReadyState>>,
        mut poll: impl FnMut() -> F,
    ) -> Result<()> {
        self.write_update(stream, None).await?;
        let frames_left = LAUNCH_UPDATE_FRAMES.saturating_sub(self.update_frames);
        let mut hold = UpdateHold::new(Instant::now(), until, frames_left);
        let shown_now = || {
            shown
                .as_ref()
                .is_some_and(|state| *state.borrow() != mss_media::GameReadyState::Waiting)
        };
        let mut failed_reads = 0;
        loop {
            let read = poll();
            tokio::pin!(read);
            let update = loop {
                tokio::select! {
                    update = &mut read => break update,
                    _ = tokio::time::sleep_until(hold.next_frame) => self.beat(stream, &mut hold).await?,
                }
            };
            if update.is_ok() && failed_reads > 0 {
                mygs_library::log::line(
                    "launch",
                    &format!("store update read recovered after {failed_reads} failed reads"),
                );
                failed_reads = 0;
            }
            match update {
                Ok(update) => match hold.step(Instant::now(), update.as_ref(), shown_now()) {
                    Some(HoldStep::Heartbeat) => self.write_update(stream, hold.last).await?,
                    Some(HoldStep::Done) => return Ok(()),
                    Some(step) => return Err(update_unfinished(step)),
                    None => {}
                },
                // A failed update ends the hold. A read that failed or was busy is no news: the
                // last progress, the stall and the time limit carry on.
                Err(error) if error.is::<mygs_store_contract::StoreError>() => return Err(error),
                Err(error) => {
                    if failed_reads == 0 {
                        mygs_library::log::line(
                            "launch",
                            &format!("store update read failed: {error:#}"),
                        );
                    }
                    failed_reads += 1;
                }
            }
            let pause = tokio::time::sleep(UPDATE_POLL);
            tokio::pin!(pause);
            loop {
                tokio::select! {
                    _ = &mut pause => break,
                    _ = tokio::time::sleep_until(hold.next_frame) => self.beat(stream, &mut hold).await?,
                }
            }
        }
    }

    /// The frame due while the hold waits.
    async fn beat(&mut self, stream: &mut impl FrameSink, hold: &mut UpdateHold) -> Result<()> {
        match hold.due(Instant::now()) {
            Some(HoldStep::Heartbeat) => self.write_update(stream, hold.last).await,
            Some(step) => Err(update_unfinished(step)),
            None => Ok(()),
        }
    }

    /// A preparing frame with the update's progress for a receiver that takes it, counted as a
    /// hold's frame: also the frames of a launch held for Steam's update before its hold starts.
    pub async fn write_update(
        &mut self,
        stream: &mut impl FrameSink,
        progress: Option<f64>,
    ) -> Result<()> {
        if self.update_frames >= LAUNCH_UPDATE_FRAMES {
            return Err(update_unfinished(HoldStep::TooLong));
        }
        self.count();
        self.update_frames += 1;
        let frame = match self.update_frame(progress) {
            Some(frame) => serde_json::to_value(frame)?,
            None => serde_json::to_value(Frame {
                mygs_launch_progress: 1,
                phase: Phase::Preparing,
            })?,
        };
        stream.send_frame(frame).await
    }

    /// The v2 preparing frame, with `progress` only for a receiver that asked: 0 while it is not
    /// known, so a receiver can tell a hold's frame (the desktop receiver extends its limit).
    fn update_frame(&mut self, progress: Option<f64>) -> Option<StageFrame> {
        let mut frame = self.next(Phase::Preparing, Instant::now())?;
        frame.progress = self.update_progress.then(|| progress.unwrap_or(0.0));
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    impl FrameSink for UnboundedSender<Value> {
        fn send_frame(
            &mut self,
            frame: Value,
        ) -> impl std::future::Future<Output = Result<()>> + Send {
            std::future::ready(self.send(frame).map_err(Into::into))
        }
    }

    impl FrameSink for Vec<(Instant, Value)> {
        fn send_frame(
            &mut self,
            frame: Value,
        ) -> impl std::future::Future<Output = Result<()>> + Send {
            self.push((Instant::now(), frame));
            std::future::ready(Ok(()))
        }
    }

    fn launch(update_progress: bool) -> crate::Action {
        crate::Action::Launch {
            game: "g".into(),
            take_over: false,
            take_over_from: None,
            preparation_progress: true,
            preparation_stages: true,
            game_ready_progress: true,
            update_progress,
            stream_target: None,
            host_output: None,
            controller: None,
            controllers: vec![],
            capture: Default::default(),
            launch_action: None,
        }
    }

    /// A host's v2 reporter for a receiver that asked for update progress.
    fn asking() -> Reporter {
        let (_, events) = tokio::sync::broadcast::channel(8);
        let mut reporter =
            Reporter::over(Some(events), stages(Plan::SteamClient { running: false }));
        reporter.update_progress = true;
        reporter
    }

    /// What the receiver saw when the host stopped sending.
    struct Followed {
        phases: Vec<Phase>,
        progress: Vec<f64>,
        budget: Budget,
        /// When the receiver had the first startup frame.
        starting: Option<Instant>,
    }

    /// The receiver's side of the launch RPC (`request`): every frame through its budget and
    /// its deadlines, on the paused clock.
    async fn follow(
        mut frames: UnboundedReceiver<Value>,
        action: crate::Action,
    ) -> Result<Followed> {
        let mut budget = Budget::new(true);
        let (mut phases, mut progress, mut starting) = (vec![], vec![], None);
        loop {
            let value = tokio::time::timeout_at(budget.deadline, frames.recv())
                .await
                .context("launch preparation stopped responding")?;
            let Some(value) = value else {
                return Ok(Followed {
                    phases,
                    progress,
                    budget,
                    starting,
                });
            };
            receive_one(&mut budget, &action, value, &mut |phase, frame| {
                if phase == Phase::Starting {
                    starting.get_or_insert_with(Instant::now);
                }
                phases.push(phase);
                progress.extend(frame.and_then(|frame| frame.progress));
            })?;
        }
    }

    fn receiver() -> (
        UnboundedSender<Value>,
        tokio::task::JoinHandle<Result<Followed>>,
    ) {
        let (send, frames) = unbounded_channel();
        (send, tokio::spawn(follow(frames, launch(true))))
    }

    /// An update that downloads one byte a second from `start` and ends after `total` bytes.
    fn downloading(
        start: Instant,
        total: u64,
    ) -> impl FnMut() -> std::future::Ready<Result<Option<JobProgress>>> {
        move || {
            let done = (Instant::now() - start).as_secs() + 1;
            std::future::ready(Ok((done < total).then(|| JobProgress {
                done: Some(done),
                total: Some(total),
                ..JobProgress::default()
            })))
        }
    }

    fn pending() -> std::future::Pending<()> {
        std::future::pending()
    }

    #[test]
    fn only_a_receiver_that_asked_for_update_progress_is_held() {
        assert!(holds_for_update(true, true, true));
        // A receiver without the capability keeps its launch: no hold, its old limits.
        assert!(!holds_for_update(true, true, false));
        assert!(!holds_for_update(false, true, true));
        assert!(!holds_for_update(true, false, true));
    }

    /// The host's frames for a Steam launch whose client applies an update, replayed through
    /// the receiver: preparation, a hold of ten minutes, then startup and the readiness wait.
    #[tokio::test(start_paused = true)]
    async fn a_held_steam_launch_prepares_then_starts_once_with_the_whole_ready_wait_after_it() {
        let (mut stream, followed) = receiver();
        let mut reporter = asking();
        // Steam's preparation: heartbeats, then the decision that a hold follows, so no
        // startup frame yet; the game's process starts with a preparing heartbeat.
        for _ in 0..4 {
            reporter.write(&mut stream, Phase::Preparing).await.unwrap();
            tokio::time::sleep(HEARTBEAT).await;
        }
        reporter.write(&mut stream, Phase::Preparing).await.unwrap();
        let hold_start = Instant::now();
        let started = reporter
            .start_after_update(&mut stream, pending(), None, downloading(hold_start, 600))
            .await
            .unwrap();
        assert!(started - hold_start >= Duration::from_secs(599));
        // The game never shows a window: the refusal comes GAME_READY_TIMEOUT less the reply
        // margin after the hold, never earlier.
        let (_window, events) = tokio::sync::watch::channel(mss_media::GameReadyState::Waiting);
        let waited = reporter
            .wait_for_game(
                &mut stream,
                pending(),
                Some(events),
                game_ready_deadline(started),
                async { Ok::<(), anyhow::Error>(()) },
            )
            .await
            .unwrap_err();
        assert_eq!(
            waited.downcast_ref::<GameReadyTimeout>(),
            Some(&GameReadyTimeout::NoWindow)
        );
        let refused = Instant::now();
        drop(stream);
        let followed = followed.await.unwrap().unwrap();
        // 120 s from the startup frame the receiver had, less the host's 5 s reply margin.
        assert_eq!(
            refused - followed.starting.unwrap(),
            Duration::from_secs(115)
        );
        // Preparing frames, then Starting: never preparation after startup.
        let first_start = followed
            .phases
            .iter()
            .position(|phase| *phase == Phase::Starting)
            .unwrap();
        assert!(
            followed.phases[first_start..]
                .iter()
                .all(|p| *p == Phase::Starting)
        );
        // The receiver took the progress and counts its whole ready wait from the hold's end.
        assert!(followed.progress.iter().any(|p| *p > 0.5 && *p < 1.0));
        assert!(followed.budget.ready_wait);
        assert_eq!(
            followed.budget.deadline - started,
            mss_transport::GAME_READY_TIMEOUT
        );
        assert!(reporter.frames() <= MAX_FRAMES + LAUNCH_UPDATE_FRAMES);

        // The order the review found: startup said before the hold. The receiver refuses it.
        let (mut stream, followed) = receiver();
        let mut reporter = asking();
        reporter.write(&mut stream, Phase::Preparing).await.unwrap();
        reporter.write(&mut stream, Phase::Starting).await.unwrap();
        let now = Instant::now();
        let _ = reporter
            .start_after_update(&mut stream, pending(), None, downloading(now, 30))
            .await;
        drop(stream);
        assert!(followed.await.unwrap().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn an_admission_that_waits_for_a_cloud_retry_to_yield_keeps_the_receiver() {
        // No update hold: admission waits out a background Cloud retry's whole yield, past
        // the receiver's limit for its first frame.
        let (mut stream, followed) = receiver();
        let mut reporter = asking();
        let wait = crate::operations::cloud::LAUNCH_YIELD + Duration::from_secs(10);
        reporter
            .admitting(Some(&mut stream), pending(), async {
                tokio::time::sleep(wait).await;
                Ok(())
            })
            .await
            .unwrap();
        reporter.starting(&mut stream).await.unwrap();
        drop(stream);
        assert!(followed.await.unwrap().is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_launch_stays_within_the_receivers_frame_limits() {
        // MyGS's update job runs to just within its limit, then the longest Steam preparation
        // (every heartbeat of it and every stage change), then Steam's own update never ends:
        // the host refuses before the receiver gives up.
        let (mut stream, followed) = receiver();
        let mut reporter = asking();
        let start = Instant::now();
        let length = (JOB_HOLD_LIMIT - Duration::from_secs(20)).as_secs();
        assert!(
            reporter
                .hold_for_job(&mut stream, pending(), async { Some(()) }, |()| {
                    downloading(start, length)()
                })
                .await
                .unwrap()
        );
        let after = Instant::now();
        let preparing = reporter
            .preparing(
                &mut stream,
                pending(),
                tokio::time::sleep(crate::admission::PREPARATION_DEADLINE - Duration::from_secs(5)),
            )
            .await;
        preparing.unwrap();
        // The admission's heartbeats came within the receiver's per-frame limit.
        assert!(Instant::now() - after >= Duration::from_secs(170));
        for _ in 0..MAX_CHANGES {
            reporter.write(&mut stream, Phase::Preparing).await.unwrap();
        }
        let hold = Instant::now();
        let error = reporter
            .start_after_update(&mut stream, pending(), None, downloading(hold, u64::MAX))
            .await
            .unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<mygs_store_contract::StoreError>()
                .unwrap()
                .code,
            mygs_store_contract::codes::UPDATE_REQUIRED
        );
        drop(stream);
        let followed = followed.await.unwrap().unwrap();
        assert_eq!(followed.budget.frames, reporter.frames());
        assert!(Instant::now() < followed.budget.preparation_end.unwrap());
        assert!(reporter.update_frames <= LAUNCH_UPDATE_FRAMES);

        // An update that never ends: the hold stops on its own limit before the receiver.
        let (mut stream, followed) = receiver();
        let mut reporter = asking();
        for _ in 0..30 {
            reporter.write(&mut stream, Phase::Preparing).await.unwrap();
        }
        let start = Instant::now();
        let error = reporter
            .start_after_update(&mut stream, pending(), None, downloading(start, u64::MAX))
            .await
            .unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<mygs_store_contract::StoreError>()
                .unwrap()
                .code,
            mygs_store_contract::codes::UPDATE_REQUIRED
        );
        assert!(Instant::now() - start >= CLIENT_UPDATE_LIMIT - UPDATE_HEARTBEAT);
        drop(stream);
        assert!(followed.await.unwrap().is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_or_busy_read_mid_hold_is_no_news() {
        let mut frames: Vec<(Instant, Value)> = vec![];
        let start = Instant::now();
        // Reads fail from 20 s to 50 s (the store was busy), then the update goes on and ends.
        let mut moving = downloading(start, 100);
        let poll = move || {
            let at = (Instant::now() - start).as_secs();
            let read = moving();
            async move {
                anyhow::ensure!(!(20..50).contains(&at), "client-update-unknown");
                read.await
            }
        };
        asking()
            .start_after_update(&mut frames, pending(), None, poll)
            .await
            .unwrap();
        assert!(Instant::now() - start >= Duration::from_secs(99));
        for pair in frames.windows(2) {
            assert!(pair[1].0 - pair[0].0 <= UPDATE_HEARTBEAT);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_receiver_that_did_not_ask_keeps_its_180_s_preparation() {
        for (update_progress, refused_at) in [(false, 180), (true, 1080)] {
            let mut budget = Budget::new(update_progress);
            let start = Instant::now();
            // A preparing frame every 10 s until the receiver refuses one.
            while budget.observe(Phase::Preparing).is_ok() {
                tokio::time::advance(Duration::from_secs(10)).await;
            }
            assert_eq!(Instant::now() - start, Duration::from_secs(refused_at));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn frames_follow_the_last_one_written_even_while_a_read_is_slow() {
        let mut frames: Vec<(Instant, Value)> = vec![];
        let mut reporter = asking();
        let start = Instant::now();
        // Each read takes 30 s, longer than a frame may wait.
        let slow = || async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(Some(JobProgress::default()))
        };
        let closed = tokio::time::sleep(Duration::from_secs(200));
        let error = reporter
            .start_after_update(&mut frames, closed, None, slow)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("disconnected"));
        // A frame as the hold starts, then one every UPDATE_HEARTBEAT.
        assert_eq!(frames[0].0, start);
        assert!(frames.len() >= 200 / UPDATE_HEARTBEAT.as_secs() as usize);
        for pair in frames.windows(2) {
            assert!(pair[1].0 - pair[0].0 <= UPDATE_HEARTBEAT);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_receiver_that_disconnects_mid_hold_ends_it() {
        let mut frames: Vec<(Instant, Value)> = vec![];
        let mut reporter = asking();
        let start = Instant::now();
        let error = reporter
            .start_after_update(
                &mut frames,
                tokio::time::sleep(Duration::from_secs(30)),
                None,
                downloading(start, u64::MAX),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("launch requester disconnected"));
        assert_eq!(Instant::now() - start, Duration::from_secs(30));
        // Never said startup.
        assert!(
            frames
                .iter()
                .all(|(_, frame)| frame["phase"] == "preparing")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_queued_job_waits_and_its_planning_and_progress_reach_the_receiver() {
        let (mut stream, followed) = receiver();
        let mut reporter = asking();
        let start = Instant::now();
        // Planning takes 20 s; the job then waits 70 s behind another download with fixed
        // progress, then downloads.
        let plan = async {
            tokio::time::sleep(Duration::from_secs(20)).await;
            Some("job-7".to_owned())
        };
        let poll = |job: String| {
            assert_eq!(job, "job-7");
            let at = (Instant::now() - start).as_secs();
            std::future::ready(Ok(match at {
                0..90 => Some(JobProgress {
                    done: Some(0),
                    total: Some(100),
                    ..JobProgress::default()
                }),
                90..160 => Some(JobProgress {
                    done: Some(at - 85),
                    total: Some(100),
                    ..JobProgress::default()
                }),
                _ => None,
            }))
        };
        assert!(
            reporter
                .hold_for_job(&mut stream, pending(), plan, poll)
                .await
                .unwrap()
        );
        assert!(Instant::now() - start >= Duration::from_secs(160));
        reporter.starting(&mut stream).await.unwrap();
        drop(stream);
        let followed = followed.await.unwrap().unwrap();
        assert!(followed.progress.iter().any(|p| *p > 0.0));
        assert_eq!(followed.phases.last(), Some(&Phase::Starting));

        // A failed job ends the hold with its refusal; no job, no hold.
        let mut frames: Vec<(Instant, Value)> = vec![];
        let failed = |_: ()| {
            std::future::ready(Err::<Option<JobProgress>, _>(update_unfinished(
                HoldStep::Stalled,
            )))
        };
        assert!(
            asking()
                .hold_for_job(&mut frames, pending(), async { Some(()) }, failed)
                .await
                .is_err()
        );
        let mut none = asking();
        assert!(
            !none
                .hold_for_job(&mut frames, pending(), async { None::<()> }, failed)
                .await
                .unwrap()
        );
        assert_eq!(none.frames(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn planning_that_finds_no_update_sends_no_update_progress() {
        let (mut stream, followed) = receiver();
        let mut reporter = asking();
        let plan = async {
            tokio::time::sleep(Duration::from_secs(20)).await;
            None::<()>
        };
        let poll = |()| std::future::ready(Ok(None));
        assert!(
            !reporter
                .hold_for_job(&mut stream, pending(), plan, poll)
                .await
                .unwrap()
        );
        assert!(reporter.frames() >= 3);
        reporter.starting(&mut stream).await.unwrap();
        drop(stream);
        let followed = followed.await.unwrap().unwrap();
        // Android would show "Updating 0%" and the desktop app would extend its limit.
        assert!(followed.progress.is_empty());
        assert!(!followed.phases.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_launch_held_for_steam_says_so_with_progress_from_its_first_frame() {
        // The frame after the decision, and the startup heartbeats, before the hold starts.
        let mut frames: Vec<(Instant, Value)> = vec![];
        let mut reporter = asking();
        reporter.write(&mut frames, Phase::Preparing).await.unwrap();
        reporter.write_update(&mut frames, None).await.unwrap();
        assert_eq!(frames.last().unwrap().1["progress"], 0.0);
        assert_eq!(frames.last().unwrap().1["phase"], "preparing");
        assert!(frames[0].1.get("progress").is_none());
        assert_eq!(reporter.update_frames, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_longer_than_its_hold_is_refused_and_keeps_running() {
        let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let job = running.clone();
        let mut frames: Vec<(Instant, Value)> = vec![];
        let start = Instant::now();
        let error = asking()
            .hold_for_job(&mut frames, pending(), async { Some(()) }, |()| {
                let running = job.load(std::sync::atomic::Ordering::SeqCst);
                downloading(start, if running { u64::MAX } else { 0 })()
            })
            .await
            .unwrap_err();
        let typed = error
            .downcast_ref::<mygs_store_contract::StoreError>()
            .unwrap();
        assert_eq!(typed.code, mygs_store_contract::codes::UPDATE_STILL_RUNNING);
        assert_eq!(
            typed.message,
            "Still updating. Play again when it finishes."
        );
        // On the wire: the code, and the same sentence for a receiver that does not know it.
        let (wire, message) = crate::launch_log::paired_refusal(&error, true);
        assert_eq!(wire.unwrap()["code"], "update-still-running");
        assert_eq!(message, "Still updating. Play again when it finishes.");
        let held = Instant::now() - start;
        assert!(held >= JOB_HOLD_LIMIT && held <= JOB_HOLD_LIMIT + UPDATE_HEARTBEAT);
        // The hold only reads the job: it is still running for the next Play.
        assert!(running.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_update_is_refused_and_the_stall_counts_only_while_it_downloads() {
        let mut frames: Vec<(Instant, Value)> = vec![];
        let start = Instant::now();
        // Bytes downloaded, then none for a minute.
        let stuck = || {
            std::future::ready(Ok(Some(JobProgress {
                done: Some(1),
                total: Some(4),
                ..JobProgress::default()
            })))
        };
        let error = asking()
            .start_after_update(&mut frames, pending(), None, stuck)
            .await
            .unwrap_err();
        let waited = Instant::now() - start;
        assert!(waited >= UPDATE_STALL && waited < UPDATE_STALL + UPDATE_POLL * 2);
        let typed = error
            .downcast_ref::<mygs_store_contract::StoreError>()
            .unwrap();
        assert_eq!(typed.code, mygs_store_contract::codes::UPDATE_REQUIRED);

        // Five minutes of planning with no bytes, a download, then two minutes of work after
        // the last byte: never a stall.
        let start = Instant::now();
        let job = move || {
            let at = (Instant::now() - start).as_secs();
            let done = match at {
                0..300 => None,
                300..400 => Some(at - 299),
                400..520 => Some(101),
                _ => return std::future::ready(Ok(None)),
            };
            std::future::ready(Ok(Some(JobProgress {
                done,
                total: Some(101),
                ..JobProgress::default()
            })))
        };
        asking()
            .start_after_update(&mut frames, pending(), None, job)
            .await
            .unwrap();
        assert!(Instant::now() - start > Duration::from_secs(500));

        // The game's window showing ends the hold too.
        let (window, shown) = tokio::sync::watch::channel(mss_media::GameReadyState::Waiting);
        window.send(mss_media::GameReadyState::Mapped).unwrap();
        let start = Instant::now();
        asking()
            .start_after_update(
                &mut frames,
                pending(),
                Some(shown),
                downloading(start, u64::MAX),
            )
            .await
            .unwrap();
        assert_eq!(Instant::now(), start);
    }

    #[test]
    fn update_progress_goes_only_to_a_receiver_that_asked_and_stays_in_range() {
        let (_announce, events) = tokio::sync::broadcast::channel(8);
        let mut reporter = Reporter::over(Some(events), stages(Plan::Plain));
        // An older receiver: the frame keeps exactly its five keys.
        let old = reporter.update_frame(Some(0.5)).unwrap();
        assert_eq!(
            serde_json::to_value(&old)
                .unwrap()
                .as_object()
                .unwrap()
                .len(),
            5
        );
        reporter.update_progress = true;
        let new = reporter.update_frame(Some(0.5)).unwrap();
        assert_eq!(serde_json::to_value(&new).unwrap()["progress"], 0.5);
        assert!(new.valid());
        // The receiver: in range, while preparing, and only when its launch asked.
        assert!(progress_asked(&new, &launch(true)));
        assert!(!progress_asked(&new, &launch(false)));
        assert!(progress_asked(&old, &launch(false)));
        let frame = |phase: &str, progress: f64| {
            serde_json::from_value::<StageFrame>(serde_json::json!({"mygs_launch_progress":2,
                "phase":phase,"stages":["checking"],"stage":"checking","note":null,
                "progress":progress}))
            .unwrap()
        };
        assert!(frame("preparing", 1.0).valid());
        assert!(!frame("preparing", 1.5).valid());
        assert!(!frame("starting", 0.5).valid());
        // The progress is the job's fraction, or its bytes.
        let bytes = JobProgress {
            done: Some(1),
            total: Some(4),
            ..JobProgress::default()
        };
        assert_eq!(fraction(&bytes), Some(0.25));
        assert_eq!(fraction(&JobProgress::default()), None);
    }

    #[test]
    fn a_receiver_that_asked_for_both_takes_readiness_frames_and_update_progress() {
        let mut budget = Budget::new(true);
        let action = launch(true);
        let mut take = |value: Value| receive_one(&mut budget, &action, value, &mut |_, _| {});
        let frame = |version: u8, phase: &str, extra: Value| {
            let mut frame = serde_json::json!({"mygs_launch_progress":version,"phase":phase,
                "stages":["checking","starting_game","playing"],"stage":"starting_game","note":null});
            if let Value::Object(extra) = extra {
                frame.as_object_mut().unwrap().extend(extra);
            }
            frame
        };
        take(frame(2, "preparing", serde_json::json!({"progress":0.4}))).unwrap();
        take(frame(2, "starting", Value::Null)).unwrap();
        take(frame(
            mss_transport::GAME_READY_PROGRESS_VERSION,
            "starting",
            Value::Null,
        ))
        .unwrap();
        assert!(budget.ready_wait);
    }
}
