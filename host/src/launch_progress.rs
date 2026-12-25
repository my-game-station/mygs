//! Explicit pre-game progress on an opted-in launch RPC. Ordinary control/media calls
//! retain their existing deadlines. Progress never reports a game as accepted.
use anyhow::{Context, Result, ensure};
use mygs_library::log::{LAUNCH_STAGES, LaunchProgress};
use mygs_store_contract::JobProgress;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::time::Instant;

mod update_hold;
pub use update_hold::*;

pub const CAPABILITY: &str = "launch-preparation-v1";
/// Frames that name the launch's stages, the current one and its note.
pub const CAPABILITY_V2: &str = "launch-preparation-v2";
/// A step that has run this long is slow.
pub const SLOW: Duration = Duration::from_secs(10);
/// Frames one launch may send: a heartbeat every 5 s of the 180 s preparation, plus
/// `MAX_CHANGES` stage and note changes, plus the startup frame and slack.
const MAX_FRAMES: usize = 80;
// The negotiated wait can send another heartbeat for each 5 s of its 120 s budget.
const READY_MAX_FRAMES: usize = MAX_FRAMES + 24;
const MAX_CHANGES: usize = 40;
pub const HEARTBEAT: Duration = Duration::from_secs(5);
/// How a launch runs, which decides the stages the launch strip shows (only the
/// stages a launch goes through).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Local and extension games.
    Plain,
    /// Epic: first launch of a game that lists prerequisites installs them; a game with
    /// Epic cloud saves syncs them next.
    Epic {
        requirements: bool,
        cloud: bool,
    },
    SteamStandalone,
    /// The official client; it is started only when it is not running.
    SteamClient {
        running: bool,
    },
}
impl Plan {
    /// From the frozen route of a resolved launch.
    /// The launch stages of Steam and Epic follow their own preparation, which the
    /// store contract's `prepare` steps do not yet describe.
    pub fn of(launch: &crate::resolver::ResolvedLaunch, client_running: impl Fn() -> bool) -> Self {
        if launch.session.kind.is_store(crate::resolver::EPIC_STORE) {
            return Self::Epic {
                requirements: crate::resolver::epic_requirements_pending(launch),
                cloud: crate::epic_cloud::pending(launch),
            };
        }
        // Launch runs through the host's own Steam/Epic code.
        if !launch.session.kind.is_store(crate::resolver::STEAM_STORE) {
            return Self::Plain;
        }
        match launch
            .session
            .applied
            .get("steam_backend")
            .and_then(Value::as_str)
        {
            Some("standalone") => Self::SteamStandalone,
            _ => Self::SteamClient {
                running: client_running(),
            },
        }
    }
}
pub fn stages(plan: Plan) -> Vec<&'static str> {
    let mut stages = vec!["checking"];
    match plan {
        Plan::Plain | Plan::SteamClient { running: true } => {}
        Plan::SteamStandalone => {
            stages.extend(["starting_steam", "signing_in", "syncing_saves"]);
        }
        Plan::SteamClient { running: false } => stages.push("starting_steam"),
        Plan::Epic {
            requirements,
            cloud,
        } => {
            if requirements {
                stages.push("installing_requirements");
            }
            if cloud {
                stages.push("syncing_saves");
            }
        }
    }
    stages.extend(["starting_game", "playing"]);
    stages
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Preparing,
    Starting,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    mygs_launch_progress: u8,
    phase: Phase,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Note {
    Slow,
    Repeat,
}
impl Note {
    pub fn code(self) -> &'static str {
        match self {
            Self::Slow => "slow",
            Self::Repeat => "repeat",
        }
    }
}
/// The v2 frame. `note` is always written, as null when there is none.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageFrame {
    mygs_launch_progress: u8,
    pub phase: Phase,
    pub stages: Vec<String>,
    pub stage: String,
    pub note: Option<Note>,
    /// A store update's progress, 0 to 1, while the launch prepares
    /// (launch-update-progress-v1). Only to a receiver that asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
}
impl StageFrame {
    fn valid(&self) -> bool {
        let known = |stage: &String| LAUNCH_STAGES.contains(&stage.as_str());
        (self.mygs_launch_progress == 2 || self.waiting_for_game())
            && known(&self.stage)
            && self.stages.iter().all(known)
            && self.progress.is_none_or(|progress| {
                self.phase == Phase::Preparing && (0.0..=1.0).contains(&progress)
            })
    }
    fn waiting_for_game(&self) -> bool {
        self.mygs_launch_progress == mss_transport::GAME_READY_PROGRESS_VERSION
            && self.phase == Phase::Starting
            && self.stage == "starting_game"
    }
}
/// Where a launch is: its stages, the current one and what to say about it. The stage only
/// moves forward; a stage announced again, or an earlier one, makes the step a repeat.
pub struct Tracker {
    stages: Vec<&'static str>,
    stage: Option<&'static str>,
    repeat: bool,
    /// When the current step, or its repeat, started.
    since: Instant,
}
impl Default for Tracker {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}
impl Tracker {
    pub fn new(now: Instant) -> Self {
        Self {
            stages: Vec::new(),
            stage: None,
            repeat: false,
            since: now,
        }
    }
    pub fn apply(&mut self, progress: LaunchProgress, now: Instant) {
        let order = |stage: &str| LAUNCH_STAGES.iter().position(|s| *s == stage);
        match progress {
            LaunchProgress::Stages(stages) => self.stages = stages,
            // Offline is its own flag, and the note is decided here, not by the announcer.
            LaunchProgress::Offline | LaunchProgress::Note(_) => {}
            LaunchProgress::Stage(stage) => {
                let forward = self
                    .stage
                    .is_none_or(|current| order(current) < order(stage));
                if forward {
                    self.stage = Some(stage);
                }
                self.repeat = !forward;
                self.since = now;
            }
        }
    }
    pub fn stage(&self) -> Option<&'static str> {
        self.stage
    }
    pub fn stages(&self) -> &[&'static str] {
        &self.stages
    }
    /// When the current step turns slow. Playing is not a step.
    fn slow_at(&self) -> Option<Instant> {
        self.stage
            .is_some_and(|stage| stage != "playing")
            .then(|| self.since + SLOW)
    }
    pub fn note(&self, now: Instant) -> Option<Note> {
        let slow_at = self.slow_at()?;
        if now >= slow_at {
            Some(Note::Slow)
        } else {
            self.repeat.then_some(Note::Repeat)
        }
    }
    fn frame(&self, phase: Phase, now: Instant) -> StageFrame {
        StageFrame {
            mygs_launch_progress: 2,
            phase,
            stages: self.stages.iter().map(|s| (*s).to_owned()).collect(),
            // Receivers and peers before "setting_up_steam" refuse a frame naming it.
            stage: match self.stage.unwrap_or(LAUNCH_STAGES[0]) {
                "setting_up_steam" => "installing_requirements",
                stage => stage,
            }
            .to_owned(),
            note: self.note(now),
            progress: None,
        }
    }
}
/// What a streamed launch tells its receiver: v1 phases, or for a receiver that asked,
/// staged frames fed by the stages this process announces.
pub struct Reporter {
    events: Option<tokio::sync::broadcast::Receiver<LaunchProgress>>,
    tracker: Tracker,
    sent: Option<(Option<&'static str>, Option<Note>)>,
    /// The phase of the last v2 frame.
    phase: Option<Phase>,
    changes: usize,
    waiting_for_game: bool,
    /// Frames written, which the receiver counts against `MAX_FRAMES`.
    frames: usize,
    /// The receiver takes a store update's progress on preparing frames.
    pub update_progress: bool,
    /// Frames written while a store update held the launch, which the receiver allows on top.
    update_frames: usize,
    /// When the receiver had its first frame.
    first_frame: Option<Instant>,
}
impl Reporter {
    /// Create it before the launch starts: stages announced earlier are not seen.
    pub fn new(v2: bool, stages: Vec<&'static str>) -> Self {
        let events = v2.then(mygs_library::log::launch_progress_events);
        mygs_library::log::launch_stages(&stages);
        Self::over(events, stages)
    }
    fn over(
        events: Option<tokio::sync::broadcast::Receiver<LaunchProgress>>,
        stages: Vec<&'static str>,
    ) -> Self {
        let now = Instant::now();
        let mut tracker = Tracker::new(now);
        if let Some(first) = stages.first().copied() {
            tracker.apply(LaunchProgress::Stage(first), now);
        }
        tracker.apply(LaunchProgress::Stages(stages), now);
        Self {
            events,
            tracker,
            sent: None,
            phase: None,
            changes: 0,
            waiting_for_game: false,
            frames: 0,
            update_progress: false,
            update_frames: 0,
            first_frame: None,
        }
    }
    /// Resolves when the stage or note differs from the last frame. Never for v1, and never
    /// after `MAX_CHANGES` (the heartbeat still carries the latest).
    pub async fn changed(&mut self) {
        let Some(events) = self.events.as_mut() else {
            return std::future::pending().await;
        };
        loop {
            let now = Instant::now();
            let state = (self.tracker.stage(), self.tracker.note(now));
            if self.changes < MAX_CHANGES && self.sent != Some(state) {
                return;
            }
            let slow_at = self.tracker.slow_at().filter(|at| *at > now);
            tokio::select! {
                event = events.recv() => match event {
                    Ok(event) => self.tracker.apply(event, Instant::now()),
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return std::future::pending().await,
                },
                _ = async { tokio::time::sleep_until(slow_at.unwrap_or(now)).await }, if slow_at.is_some() => {}
            }
        }
    }
    fn count(&mut self) {
        self.frames += 1;
        self.first_frame.get_or_insert_with(Instant::now);
    }
    pub async fn write(&mut self, stream: &mut impl FrameSink, phase: Phase) -> Result<()> {
        self.count();
        let frame = match self.next(phase, Instant::now()) {
            Some(frame) => serde_json::to_value(frame)?,
            None => serde_json::to_value(Frame {
                mygs_launch_progress: 1,
                phase,
            })?,
        };
        stream.send_frame(frame).await
    }
    /// Game startup begins. A receiver that follows the steps hears it on every launch, and
    /// again when the step turns slow (`changed`); v1 keeps the frames it had.
    pub async fn starting(&mut self, stream: &mut impl FrameSink) -> Result<()> {
        for frame in self.startup(Instant::now()) {
            self.count();
            stream.send_frame(serde_json::to_value(frame)?).await?;
        }
        Ok(())
    }
    /// The launched compositor can report readiness. Keep the same stage and advertise
    /// the longer wait only to a receiver that asked for it.
    async fn waiting_for_game(&mut self, stream: &mut impl FrameSink) -> Result<()> {
        self.waiting_for_game = true;
        self.write(stream, Phase::Starting).await
    }
    /// Wait for the launched game's first frame by `deadline`, telling the receiver the game
    /// is still starting, and for `started` (the store's check that the game started); ends
    /// when the receiver disconnects (`closed`).
    pub async fn wait_for_game(
        &mut self,
        stream: &mut impl FrameSink,
        closed: impl std::future::Future<Output = ()>,
        events: Option<tokio::sync::watch::Receiver<mss_media::GameReadyState>>,
        deadline: Instant,
        started: impl std::future::Future<Output = Result<()>>,
    ) -> Result<()> {
        self.waiting_for_game(stream).await?;
        let ready = game_started(events, deadline, started);
        tokio::pin!(ready);
        tokio::pin!(closed);
        let mut heartbeat = tokio::time::interval(HEARTBEAT);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        heartbeat.tick().await;
        loop {
            tokio::select! {
                _ = &mut closed => anyhow::bail!("launch requester disconnected"),
                result = &mut ready => return result,
                _ = heartbeat.tick() => self.write(stream, Phase::Starting).await?,
                _ = self.changed() => self.write(stream, Phase::Starting).await?,
            }
        }
    }
    /// The startup frame, after the preparing frame a receiver wants first when the launch
    /// sent none. Nothing for v1, or once startup was said.
    fn startup(&mut self, now: Instant) -> Vec<StageFrame> {
        let phases: &[Phase] = match self.phase {
            None => &[Phase::Preparing, Phase::Starting],
            Some(Phase::Preparing) => &[Phase::Starting],
            Some(Phase::Starting) => &[],
        };
        phases
            .iter()
            .filter_map(|phase| self.next(*phase, now))
            .collect()
    }
    /// The v2 frame to send now; `None` for a v1 receiver.
    fn next(&mut self, phase: Phase, now: Instant) -> Option<StageFrame> {
        let events = self.events.as_mut()?;
        self.phase = Some(phase);
        loop {
            match events.try_recv() {
                Ok(event) => self.tracker.apply(event, now),
                Err(TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        // Startup is its stage unless the launch already said so: not a repeat.
        let order = |stage: &str| LAUNCH_STAGES.iter().position(|s| *s == stage);
        if phase == Phase::Starting && self.tracker.stage().and_then(order) < order("starting_game")
        {
            self.tracker
                .apply(LaunchProgress::Stage("starting_game"), now);
        }
        let mut frame = self.tracker.frame(phase, now);
        if self.waiting_for_game && phase == Phase::Starting {
            frame.mygs_launch_progress = mss_transport::GAME_READY_PROGRESS_VERSION;
        }
        let state = (self.tracker.stage(), frame.note);
        if self.sent != Some(state) {
            self.changes += 1;
            if self.sent.map(|sent| sent.1) != Some(frame.note) {
                mygs_library::log::launch_note(frame.note.map_or("none", Note::code));
            }
            self.sent = Some(state);
        }
        Some(frame)
    }
}
/// Where a launch's frames go: the launch RPC's stream, or a test's recording.
pub trait FrameSink {
    fn send_frame(&mut self, frame: Value) -> impl std::future::Future<Output = Result<()>> + Send;
}
impl<S: FrameSink> FrameSink for &mut S {
    fn send_frame(&mut self, frame: Value) -> impl std::future::Future<Output = Result<()>> + Send {
        (**self).send_frame(frame)
    }
}
impl FrameSink for mss_transport::quinn::SendStream {
    async fn send_frame(&mut self, frame: Value) -> Result<()> {
        mss_transport::write_json(self, &frame).await
    }
}
pub async fn write(stream: &mut mss_transport::quinn::SendStream, phase: Phase) -> Result<()> {
    mss_transport::write_json(
        stream,
        &Frame {
            mygs_launch_progress: 1,
            phase,
        },
    )
    .await
}

/// A frame carries an update's progress only on a launch that asked for it.
fn progress_asked(frame: &StageFrame, action: &crate::Action) -> bool {
    frame.progress.is_none()
        || matches!(
            action,
            crate::Action::Launch {
                update_progress: true,
                ..
            }
        )
}

struct Budget {
    deadline: Instant,
    preparation_end: Option<Instant>,
    started: bool,
    ready_wait: bool,
    frames: usize,
    /// Frames allowed on top for a store update's hold (launch-update-progress-v1).
    update_frames: usize,
}
impl Budget {
    fn new(update_progress: bool) -> Self {
        Self {
            deadline: Instant::now() + mss_transport::CONTROL_TIMEOUT,
            preparation_end: None,
            started: false,
            ready_wait: false,
            frames: 0,
            update_frames: if update_progress {
                mss_transport::LAUNCH_UPDATE_FRAMES
            } else {
                0
            },
        }
    }
    fn observe(&mut self, phase: Phase) -> Result<()> {
        ensure!(
            Instant::now() < self.deadline,
            "launch progress deadline expired"
        );
        self.frames += 1;
        ensure!(
            self.frames
                <= self.update_frames
                    + if self.ready_wait {
                        READY_MAX_FRAMES
                    } else {
                        MAX_FRAMES
                    },
            "too many launch preparation frames"
        );
        match phase {
            Phase::Preparing => {
                ensure!(
                    !self.started,
                    "preparation cannot restart after game startup"
                );
                let end = *self.preparation_end.get_or_insert_with(|| {
                    // A host may hold the launch of a receiver that asked for update
                    // progress while a store update runs.
                    let update = if self.update_frames > 0 {
                        CLIENT_UPDATE_LIMIT
                    } else {
                        Duration::ZERO
                    };
                    Instant::now() + crate::admission::PREPARATION_DEADLINE + update
                });
                ensure!(Instant::now() < end, "game preparation timed out");
                self.deadline = end.min(Instant::now() + crate::admission::PREPARATION_HEARTBEAT);
            }
            Phase::Starting => {
                ensure!(
                    self.preparation_end.is_some(),
                    "unexpected game startup progress"
                );
                // A later startup frame only carries the note: startup keeps its one limit.
                if !self.started {
                    self.started = true;
                    self.deadline = Instant::now() + mss_transport::CONTROL_TIMEOUT;
                }
            }
        }
        Ok(())
    }

    fn observe_ready_wait(&mut self) -> Result<()> {
        ensure!(self.started, "game readiness wait before startup");
        self.observe(Phase::Starting)?;
        if !self.ready_wait {
            self.ready_wait = true;
            self.deadline += mss_transport::GAME_READY_TIMEOUT - mss_transport::CONTROL_TIMEOUT;
        }
        Ok(())
    }
}
/// Consumes only the explicitly negotiated progress protocol. A final Reply is unchanged.
/// `progress` gets the phase and the whole frame when the host includes stages.
pub async fn request(
    connection: &mss_transport::quinn::Connection,
    request: &crate::Request,
    progress: impl FnMut(Phase, Option<&StageFrame>),
) -> Result<crate::Reply> {
    let (mut send, mut receive) =
        tokio::time::timeout(mss_transport::CONTROL_TIMEOUT, connection.open_bi()).await??;
    mss_transport::write_json(&mut send, request).await?;
    send.finish()?;
    let budget = Budget::new(matches!(
        request.action,
        crate::Action::Launch {
            update_progress: true,
            ..
        }
    ));
    read_reply(
        budget,
        &request.action,
        async || mss_transport::read_json(&mut receive).await,
        progress,
    )
    .await
}
/// The launch RPC's read loop: each message must come before the budget's moving deadline.
async fn read_reply(
    mut budget: Budget,
    action: &crate::Action,
    mut next: impl AsyncFnMut() -> Result<Value>,
    mut progress: impl FnMut(Phase, Option<&StageFrame>),
) -> Result<crate::Reply> {
    loop {
        let value = tokio::time::timeout_at(budget.deadline, next())
            .await
            .context("launch preparation stopped responding")??;
        if let Some(reply) = receive_one(&mut budget, action, value, &mut progress)? {
            return Ok(reply);
        }
    }
}
/// One message of the launch RPC: a progress frame, checked against `budget`, or the reply.
fn receive_one(
    budget: &mut Budget,
    action: &crate::Action,
    value: Value,
    progress: &mut impl FnMut(Phase, Option<&StageFrame>),
) -> Result<Option<crate::Reply>> {
    if value["mygs_launch_progress"] == 2
        || value["mygs_launch_progress"] == mss_transport::GAME_READY_PROGRESS_VERSION
    {
        let frame: StageFrame =
            serde_json::from_value(value).context("invalid launch preparation progress")?;
        ensure!(frame.valid(), "invalid launch preparation progress");
        ensure!(progress_asked(&frame, action), "unexpected update progress");
        if frame.waiting_for_game() {
            ensure!(
                matches!(
                    action,
                    crate::Action::Launch {
                        game_ready_progress: true,
                        ..
                    }
                ),
                "unexpected game readiness progress"
            );
            budget.observe_ready_wait()?;
        } else {
            budget.observe(frame.phase)?;
        }
        progress(frame.phase, Some(&frame));
    } else if value.get("mygs_launch_progress").is_some() {
        let frame: Frame =
            serde_json::from_value(value).context("invalid launch preparation progress")?;
        ensure!(
            frame.mygs_launch_progress == 1,
            "unsupported launch preparation progress"
        );
        budget.observe(frame.phase)?;
        progress(frame.phase, None);
    } else {
        return serde_json::from_value(value)
            .map(Some)
            .context("invalid final launch acknowledgement");
    }
    Ok(None)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_stages_a_launch_goes_through_in_launch_order() {
        assert_eq!(
            stages(Plan::SteamStandalone),
            [
                "checking",
                "starting_steam",
                "signing_in",
                "syncing_saves",
                "starting_game",
                "playing"
            ]
        );
        assert_eq!(
            stages(Plan::Epic {
                requirements: false,
                cloud: false
            }),
            ["checking", "starting_game", "playing"]
        );
        assert_eq!(
            stages(Plan::Epic {
                requirements: true,
                cloud: true
            }),
            [
                "checking",
                "installing_requirements",
                "syncing_saves",
                "starting_game",
                "playing"
            ]
        );
        assert_eq!(
            stages(Plan::Epic {
                requirements: false,
                cloud: true
            }),
            ["checking", "syncing_saves", "starting_game", "playing"]
        );
        assert_eq!(
            stages(Plan::Plain),
            ["checking", "starting_game", "playing"]
        );
        assert_eq!(
            stages(Plan::SteamClient { running: true }),
            ["checking", "starting_game", "playing"]
        );
        assert_eq!(
            stages(Plan::SteamClient { running: false }),
            ["checking", "starting_steam", "starting_game", "playing"]
        );
    }
    #[test]
    fn heartbeat_never_renews_total_preparation_budget_and_startup_is_separate() {
        let mut budget = Budget::new(false);
        budget.observe(Phase::Preparing).unwrap();
        let total = budget.preparation_end;
        budget.observe(Phase::Preparing).unwrap();
        assert_eq!(budget.preparation_end, total);
        budget.observe(Phase::Starting).unwrap();
        assert!(budget.deadline > Instant::now() + Duration::from_secs(29));
        assert!(budget.observe(Phase::Preparing).is_err());
        // Startup may be said again (it turned slow), and that buys no time.
        let limit = budget.deadline;
        budget.observe(Phase::Starting).unwrap();
        assert_eq!(budget.deadline, limit);
        budget.deadline = Instant::now() - Duration::from_millis(1);
        assert!(budget.observe(Phase::Starting).is_err());
    }
    /// Preparation frames 5 s apart carry a launch past the 30 s control deadline, and it lapses
    /// one heartbeat after the last frame.
    #[tokio::test(start_paused = true)]
    async fn preparation_frames_outlive_the_control_deadline_until_they_stop() {
        let action = crate::Action::Launch {
            game: "ab".repeat(32),
            take_over: false,
            take_over_from: None,
            preparation_progress: true,
            preparation_stages: false,
            game_ready_progress: false,
            update_progress: false,
            stream_target: None,
            host_output: None,
            controller: None,
            capture: Default::default(),
            launch_action: None,
            controllers: vec![],
        };
        let preparing = serde_json::json!({"mygs_launch_progress": 1, "phase": "preparing"});
        let starting = serde_json::json!({"mygs_launch_progress": 1, "phase": "starting"});
        let reply = serde_json::json!({"ok": true, "message": "ok", "games": [], "running": "fixture", "session_id": null});
        for stalls in [false, true] {
            let began = Instant::now();
            let mut sent = 0;
            let mut phases = Vec::new();
            let result = read_reply(
                Budget::new(false),
                &action,
                async || {
                    sent += 1;
                    match sent {
                        1..=7 => {
                            if sent > 1 {
                                tokio::time::sleep(Duration::from_secs(5)).await;
                            }
                            Ok(preparing.clone())
                        }
                        _ if stalls => std::future::pending().await,
                        8 => Ok(starting.clone()),
                        _ => Ok(reply.clone()),
                    }
                },
                |phase, _| phases.push(phase),
            )
            .await;
            if stalls {
                assert!(result.is_err());
                assert_eq!(
                    Instant::now() - began,
                    Duration::from_secs(30) + crate::admission::PREPARATION_HEARTBEAT
                );
            } else {
                assert_eq!(result.unwrap().running.as_deref(), Some("fixture"));
                assert_eq!(Instant::now() - began, Duration::from_secs(30));
                assert_eq!(phases.iter().filter(|p| **p == Phase::Preparing).count(), 7);
            }
        }
    }
    #[tokio::test(start_paused = true)]
    async fn every_v2_launch_is_told_startup_and_when_it_turns_slow() {
        let now = Instant::now;
        // A launch that prepared nothing: the preparing frame comes first, as a receiver's
        // budget wants, then startup; saying it again sends nothing.
        let (_announce, events) = tokio::sync::broadcast::channel(8);
        let mut plain = Reporter::over(Some(events), stages(Plan::Plain));
        let frames = plain.startup(now());
        let said = |frames: &[StageFrame]| {
            frames
                .iter()
                .map(|f| (f.phase, f.stage.clone(), f.note))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            said(&frames),
            [
                (Phase::Preparing, "checking".to_owned(), None),
                (Phase::Starting, "starting_game".to_owned(), None)
            ]
        );
        assert!(plain.startup(now()).is_empty());
        // Starting game is a step like the others: slow after 10 s, said once.
        let sent = now();
        plain.changed().await;
        assert_eq!(now() - sent, SLOW);
        let slow = plain.next(Phase::Starting, now()).unwrap();
        assert_eq!(
            (slow.stage.as_str(), slow.note),
            ("starting_game", Some(Note::Slow))
        );
        let minute = Duration::from_secs(60);
        assert!(tokio::time::timeout(minute, plain.changed()).await.is_err());
        // The receiver takes exactly that sequence.
        let mut budget = Budget::new(false);
        for frame in frames.iter().chain([&slow]) {
            assert!(frame.valid());
            budget.observe(frame.phase).unwrap();
        }
        // A launch that already sent preparing frames gets startup alone.
        let (_announce, events) = tokio::sync::broadcast::channel(8);
        let mut steam = Reporter::over(Some(events), stages(Plan::SteamStandalone));
        steam.next(Phase::Preparing, now()).unwrap();
        assert_eq!(said(&steam.startup(now())).len(), 1);
        // v1 is never sent a frame it did not get before.
        let mut v1 = Reporter::over(None, stages(Plan::Plain));
        assert!(v1.startup(now()).is_empty());
    }
    #[test]
    fn a_stage_only_moves_forward_and_a_step_run_again_is_a_repeat_until_it_is_slow() {
        use LaunchProgress::{Note as Said, Offline, Stage, Stages};
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let mut tracker = Tracker::new(start);
        assert_eq!((tracker.stage(), tracker.note(at(60))), (None, None));
        tracker.apply(Stages(stages(Plan::SteamStandalone)), start);
        tracker.apply(Stage("checking"), start);
        assert_eq!(tracker.note(at(9)), None);
        assert_eq!(tracker.note(at(10)), Some(Note::Slow));
        // Forward clears the note and restarts the step's time.
        tracker.apply(Stage("starting_steam"), at(12));
        tracker.apply(Stage("signing_in"), at(13));
        assert_eq!(
            (tracker.stage(), tracker.note(at(14))),
            (Some("signing_in"), None)
        );
        // An earlier stage keeps the stage and makes the step a repeat.
        tracker.apply(Stage("starting_steam"), at(20));
        assert_eq!(
            (tracker.stage(), tracker.note(at(21))),
            (Some("signing_in"), Some(Note::Repeat))
        );
        // The same stage again restarts the repeat's time; slow replaces repeat after 10 s.
        tracker.apply(Stage("signing_in"), at(25));
        assert_eq!(tracker.note(at(34)), Some(Note::Repeat));
        assert_eq!(tracker.note(at(35)), Some(Note::Slow));
        // Announced notes and the offline flag do not move it.
        tracker.apply(Said(None), at(36));
        tracker.apply(Offline, at(36));
        assert_eq!(tracker.note(at(36)), Some(Note::Slow));
        tracker.apply(Stage("syncing_saves"), at(40));
        assert_eq!(
            (tracker.stage(), tracker.note(at(41))),
            (Some("syncing_saves"), None)
        );
        // Playing is not a step: never slow, never a repeat.
        tracker.apply(Stage("playing"), at(50));
        tracker.apply(Stage("playing"), at(51));
        assert_eq!(tracker.note(at(500)), None);
        assert_eq!(tracker.stages(), stages(Plan::SteamStandalone));
    }
    #[test]
    fn steam_first_run_setup_is_a_stage_after_sign_in() {
        let start = Instant::now();
        let mut tracker = Tracker::new(start);
        tracker.apply(LaunchProgress::Stages(stages(Plan::SteamStandalone)), start);
        tracker.apply(LaunchProgress::Stage("signing_in"), start);
        let setup = mygs_library::log::parse_launch_progress(
            "1 [myhost] launch-progress stage=setting_up_steam",
        )
        .unwrap();
        tracker.apply(setup, start);
        assert_eq!(tracker.stage(), Some("setting_up_steam"));
        // The frame to a receiver uses a stage every existing receiver knows.
        assert_eq!(
            tracker.frame(Phase::Preparing, start).stage,
            "installing_requirements"
        );
        tracker.apply(LaunchProgress::Stage("syncing_saves"), start);
        assert_eq!(
            (tracker.stage(), tracker.note(start)),
            (Some("syncing_saves"), None)
        );
    }
    #[test]
    fn a_v2_frame_has_exactly_its_five_keys_and_rejects_unknown_names() {
        let now = Instant::now();
        let mut tracker = Tracker::new(now);
        tracker.apply(LaunchProgress::Stages(stages(Plan::Plain)), now);
        tracker.apply(LaunchProgress::Stage("checking"), now);
        assert_eq!(
            serde_json::to_value(tracker.frame(Phase::Preparing, now)).unwrap(),
            serde_json::json!({"mygs_launch_progress":2,"phase":"preparing",
                "stages":["checking","starting_game","playing"],"stage":"checking","note":null})
        );
        assert_eq!(
            serde_json::to_value(tracker.frame(Phase::Preparing, now + SLOW)).unwrap()["note"],
            "slow"
        );
        let frame = |stage: &str, note: Value, version: u8| {
            serde_json::from_value::<StageFrame>(serde_json::json!({"mygs_launch_progress":version,
                "phase":"preparing","stages":["checking"],"stage":stage,"note":note}))
            .ok()
            .filter(StageFrame::valid)
        };
        assert!(frame("checking", Value::Null, 2).is_some());
        assert!(frame("signing_in", "repeat".into(), 2).is_some());
        assert!(frame("made_up", Value::Null, 2).is_none());
        assert!(frame("checking", "fast".into(), 2).is_none());
        assert!(frame("checking", Value::Null, 3).is_none());
        // A v1 frame stays what it was, byte for byte.
        assert_eq!(
            serde_json::to_string(&Frame {
                mygs_launch_progress: 1,
                phase: Phase::Preparing
            })
            .unwrap(),
            r#"{"mygs_launch_progress":1,"phase":"preparing"}"#
        );
    }
    #[tokio::test(start_paused = true)]
    async fn a_reporter_sends_v2_only_when_asked_and_reports_a_change_once() {
        let minute = Duration::from_secs(60);
        let mut v1 = Reporter::over(None, stages(Plan::Plain));
        assert!(v1.next(Phase::Preparing, Instant::now()).is_none());
        assert!(tokio::time::timeout(minute, v1.changed()).await.is_err());
        // Its own channel: the process-wide one also carries other tests' stages.
        let (announce, events) = tokio::sync::broadcast::channel(8);
        let mut v2 = Reporter::over(Some(events), stages(Plan::SteamStandalone));
        // The first frame is a change; after it nothing changes until the step is slow.
        v2.changed().await;
        let first = v2.next(Phase::Preparing, Instant::now()).unwrap();
        assert_eq!((first.stage.as_str(), first.note), ("checking", None));
        let sent = Instant::now();
        v2.changed().await;
        assert_eq!(Instant::now() - sent, SLOW);
        let slow = v2.next(Phase::Preparing, Instant::now()).unwrap();
        assert_eq!(slow.note, Some(Note::Slow));
        // An announced stage is a change at once, and the same stage again is a repeat.
        for (stage, note) in [("signing_in", None), ("signing_in", Some(Note::Repeat))] {
            announce.send(LaunchProgress::Stage(stage)).unwrap();
            let sent = Instant::now();
            v2.changed().await;
            assert_eq!(Instant::now(), sent);
            let frame = v2.next(Phase::Preparing, Instant::now()).unwrap();
            assert_eq!((frame.stage.as_str(), frame.note), (stage, note));
        }
        // Startup names its stage once and clears the note; a second frame is no repeat.
        for _ in 0..2 {
            let starting = v2.next(Phase::Starting, Instant::now()).unwrap();
            assert_eq!(
                (starting.stage.as_str(), starting.note),
                ("starting_game", None)
            );
        }
        // Changes are capped; the heartbeat still carries the latest.
        v2.changes = MAX_CHANGES;
        assert!(tokio::time::timeout(minute, v2.changed()).await.is_err());
        assert_eq!(
            v2.next(Phase::Starting, Instant::now()).unwrap().note,
            Some(Note::Slow)
        );
    }
    #[test]
    fn the_frame_cap_fits_every_heartbeat_and_change_of_one_preparation() {
        let heartbeats =
            (crate::admission::PREPARATION_DEADLINE.as_secs() / HEARTBEAT.as_secs()) as usize;
        assert!(heartbeats + MAX_CHANGES < MAX_FRAMES);
        let mut budget = Budget::new(false);
        for _ in 0..MAX_FRAMES {
            budget.observe(Phase::Preparing).unwrap();
        }
        assert!(budget.observe(Phase::Preparing).is_err());
    }
    #[test]
    fn stale_or_malformed_progress_cannot_extend_a_launch() {
        let mut budget = Budget::new(false);
        assert!(budget.observe(Phase::Starting).is_err());
        budget.deadline = Instant::now() - Duration::from_millis(1);
        assert!(budget.observe(Phase::Preparing).is_err());
        assert!(
            serde_json::from_value::<Frame>(
                serde_json::json!({"mygs_launch_progress":1,"phase":"preparing","token":"ignored"})
            )
            .is_err()
        );
        let mut budget = Budget::new(false);
        budget.observe(Phase::Preparing).unwrap();
        budget.preparation_end = Some(Instant::now() - Duration::from_millis(1));
        assert!(budget.observe(Phase::Preparing).is_err());
    }
}

/// Leave a margin to send the refusal within the receiver's existing startup deadline.
pub fn game_ready_deadline(start: Instant) -> Instant {
    const REPLY_MARGIN: Duration = Duration::from_secs(5);
    start + mss_transport::GAME_READY_TIMEOUT - REPLY_MARGIN
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameReadyTimeout {
    NoWindow,
    NoFrame,
    /// The game never reached its store (a Steam app that never registered with the core).
    NotStarted,
}

impl GameReadyTimeout {
    pub fn code(self) -> &'static str {
        use mygs_store_contract::codes;
        match self {
            Self::NoWindow => codes::GAME_WINDOW_NEVER_SHOWN,
            Self::NoFrame => codes::GAME_FIRST_FRAME_MISSING,
            Self::NotStarted => codes::GAME_NOT_STARTED,
        }
    }
}

impl std::fmt::Display for GameReadyTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoWindow => "The game window did not open.",
            Self::NoFrame => "The game window opened but showed no picture.",
            Self::NotStarted => "The game did not start.",
        })
    }
}
impl std::error::Error for GameReadyTimeout {}

/// A launch the Steam core owns waits until the game's own program runs; one whose program
/// does not run within `START_LIMIT` of `spawned` did not start. `program` finds the
/// game's own program below the compositor. When the program is unknown there is nothing to
/// watch: reaching Steam within the same limit is the started signal instead. The limit ends
/// early enough that the last check is answered before `ready_deadline`, the receiver's
/// window wait: a game that never started is told so, not that its window did not open. A window the game showed (`shown` past Waiting) counts as
/// started whatever Steam says. Other launches, and an older core, pass at once. A refused launch abandons the
/// core. Dropped mid-check (the receiver left), the core keeps an unanswered request and is
/// drained, not kept warm.
pub async fn reached_steam(
    runtime: Option<&mut mygs_store_steam::standalone::Runtime>,
    app: Option<u32>,
    shown: Option<tokio::sync::watch::Receiver<mss_media::GameReadyState>>,
    mut program: crate::game_program::ProgramStart,
    spawned: Instant,
    ready_deadline: Instant,
) -> Result<()> {
    use mygs_store_steam::standalone::{
        APP_RUNNING_LIMIT, Registration, START_LIMIT, check_registration,
    };
    let (Some(runtime), Some(app)) = (runtime, app) else {
        return Ok(());
    };
    let mut shown = shown;
    let is_shown = |shown: &Option<tokio::sync::watch::Receiver<mss_media::GameReadyState>>| {
        shown
            .as_ref()
            .is_some_and(|state| *state.borrow() != mss_media::GameReadyState::Waiting)
    };
    // A check started at the deadline takes at most APP_RUNNING_LIMIT; one second to spare.
    let last = ready_deadline - APP_RUNNING_LIMIT - Duration::from_secs(1);
    let deadline = (spawned + START_LIMIT).min(last);
    let mut steam = Some(false);
    loop {
        if is_shown(&shown) {
            return Ok(());
        }
        match check_registration(runtime, app, program.running(), deadline, &mut steam).await {
            None => {
                // A window that shows ends the wait at once; a closed pipe only waits out the second.
                let changed = async {
                    let Some(state) = shown.as_mut() else {
                        return std::future::pending().await;
                    };
                    if state.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                };
                tokio::select! {
                    _ = tokio::time::sleep_until(deadline.min(Instant::now() + Duration::from_secs(1))) => {}
                    _ = changed => {}
                }
            }
            // A window that showed while the check ran counts only over a core still in step:
            // the game's post-play Cloud upload needs it.
            Some(Registration::NotStarted) if !is_shown(&shown) || !runtime.usable() => {
                runtime.abandon();
                return Err(GameReadyTimeout::NotStarted.into());
            }
            Some(_) => return Ok(()),
        }
    }
}

/// The window wait and the Steam check together; the first failure ends both.
pub async fn game_started(
    events: Option<tokio::sync::watch::Receiver<mss_media::GameReadyState>>,
    deadline: Instant,
    started: impl std::future::Future<Output = Result<()>>,
) -> Result<()> {
    tokio::try_join!(wait_for_game_ready(events, deadline), started).map(|_| ())
}

/// Older compositors bypass the readiness gate and use the existing media startup.
pub async fn wait_for_game_ready(
    events: Option<tokio::sync::watch::Receiver<mss_media::GameReadyState>>,
    deadline: Instant,
) -> Result<()> {
    use mss_media::GameReadyState::Presented;
    let Some(mut events) = events else {
        return Ok(());
    };
    let wait = async {
        if events.wait_for(|state| *state == Presented).await.is_err() {
            // A closed pipe still has a last observed state. Keep the same deadline.
            std::future::pending::<()>().await;
        }
    };
    if tokio::time::timeout_at(deadline, wait).await.is_err() {
        use mss_media::GameReadyState::{Mapped, Waiting};
        return match *events.borrow() {
            Waiting => Err(GameReadyTimeout::NoWindow.into()),
            Mapped => Err(GameReadyTimeout::NoFrame.into()),
            Presented => Ok(()),
        };
    }
    Ok(())
}

#[cfg(test)]
mod game_ready_tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn game_ready_timeout_without_a_window_has_its_own_wire_code() {
        let (_send, events) = tokio::sync::watch::channel(mss_media::GameReadyState::Waiting);
        let error = wait_for_game_ready(Some(events), Instant::now() + Duration::from_secs(5))
            .await
            .unwrap_err();
        let (wire, _) = crate::launch_log::paired_refusal(&error, true);
        assert_eq!(wire.unwrap()["code"], "game-window-never-shown");
    }

    #[tokio::test(start_paused = true)]
    async fn game_ready_timeout_after_mapping_has_its_own_wire_code() {
        let (_send, events) = tokio::sync::watch::channel(mss_media::GameReadyState::Mapped);
        let error = wait_for_game_ready(Some(events), Instant::now() + Duration::from_secs(5))
            .await
            .unwrap_err();
        let (wire, _) = crate::launch_log::paired_refusal(&error, true);
        assert_eq!(wire.unwrap()["code"], "game-first-frame-missing");
    }

    #[test]
    fn a_game_that_did_not_start_has_its_own_temporary_code() {
        let error = anyhow::Error::new(GameReadyTimeout::NotStarted);
        let (wire, message) = crate::launch_log::paired_refusal(&error, true);
        let wire = wire.unwrap();
        assert_eq!(wire["code"], "game-not-started");
        let category = mygs_store_contract::codes::category("game-not-started");
        assert_eq!(
            category,
            Some(mygs_store_contract::ErrorCategory::Temporary)
        );
        assert_eq!(wire["category"], serde_json::to_value(category).unwrap());
        assert_eq!(message, "The game did not start.");
    }

    fn no_program() -> crate::game_program::ProgramStart {
        crate::game_program::ProgramStart::new(std::path::Path::new("/nonexistent"), 0, None)
    }

    /// A receiver window wait that never ends first.
    fn far() -> Instant {
        Instant::now() + Duration::from_secs(3600)
    }

    /// A core that answers every `app.running` with not running.
    fn never_running() -> mygs_store_steam::standalone::Runtime {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let (input, requests) = tokio::io::duplex(4096);
        let (mut replies, output) = tokio::io::duplex(4096);
        tokio::spawn(async move {
            let mut requests = tokio::io::BufReader::new(requests);
            loop {
                let mut line = String::new();
                if requests.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                let reply =
                    serde_json::json!({"id":request["id"],"ok":true,"result":{"running":false}});
                replies
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        mygs_store_steam::standalone::Runtime::over(Box::new(input), Box::new(output))
    }

    /// A streamed launch whose game never starts (no program, no window, never running): the
    /// receiver hears the game did not start before its window wait ends, and the core is
    /// abandoned.
    #[tokio::test(start_paused = true)]
    async fn a_streamed_launch_that_never_starts_ends_as_not_started_before_the_window_wait() {
        let proc = tempfile::tempdir().unwrap();
        let program =
            crate::game_program::ProgramStart::new(proc.path(), 10, Some("Game.exe".into()));
        let mut runtime = never_running();
        let (_window, events) = tokio::sync::watch::channel(mss_media::GameReadyState::Waiting);
        let start = Instant::now();
        let ready_deadline = game_ready_deadline(start);
        let started = reached_steam(
            Some(&mut runtime),
            Some(620),
            Some(events.clone()),
            program,
            start,
            ready_deadline,
        );
        let error = game_started(Some(events), ready_deadline, started)
            .await
            .unwrap_err();
        assert!(matches!(
            error.downcast_ref(),
            Some(GameReadyTimeout::NotStarted)
        ));
        assert!(Instant::now() < ready_deadline);
        assert!(!runtime.usable());
    }

    /// Rayman Legends Retold streamed: its program runs below the compositor from 15 s and
    /// the app never answers running in Steam. The game started, with the core in step.
    #[tokio::test(start_paused = true)]
    async fn a_running_game_program_started_although_steam_never_sees_the_app() {
        let proc = tempfile::tempdir().unwrap();
        let program =
            crate::game_program::ProgramStart::new(proc.path(), 10, Some("Game.exe".into()));
        let starting = {
            let dir = proc.path().join("11");
            async move {
                tokio::time::sleep(Duration::from_secs(15)).await;
                std::fs::create_dir(&dir).unwrap();
                std::fs::write(dir.join("stat"), "11 (Game.exe) S 10 11 11 0").unwrap();
                std::fs::write(dir.join("cmdline"), b"C:\\games\\Game.exe\0").unwrap();
            }
        };
        let mut runtime = never_running();
        let start = Instant::now();
        let (result, ()) = tokio::join!(
            reached_steam(
                Some(&mut runtime),
                Some(620),
                None,
                program,
                start,
                game_ready_deadline(start),
            ),
            starting
        );
        result.unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(17),
            "{:?}",
            start.elapsed()
        );
        assert!(runtime.usable());
    }

    /// An unknown program: reaching Steam is the started signal; never reaching it ends at
    /// two minutes.
    #[tokio::test(start_paused = true)]
    async fn an_unknown_program_falls_back_to_reaching_steam() {
        let start = Instant::now();
        let mut runtime = never_running();
        let error = reached_steam(
            Some(&mut runtime),
            Some(620),
            None,
            no_program(),
            start,
            far(),
        )
        .await
        .unwrap_err();
        assert!(matches!(
            error.downcast_ref(),
            Some(GameReadyTimeout::NotStarted)
        ));
        assert_eq!(start.elapsed(), mygs_store_steam::standalone::START_LIMIT);
    }

    #[tokio::test(start_paused = true)]
    async fn a_launch_without_a_steam_core_passes_the_steam_gate_at_once() {
        let now = Instant::now();
        reached_steam(None, Some(620), None, no_program(), now, far())
            .await
            .unwrap();
        assert_eq!(Instant::now(), now);
    }

    /// A core that never sees the app: the game still started once its window showed.
    #[tokio::test(start_paused = true)]
    async fn a_shown_window_counts_as_started_although_steam_never_saw_the_app() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let (input, requests) = tokio::io::duplex(4096);
        let (mut replies, output) = tokio::io::duplex(4096);
        tokio::spawn(async move {
            let mut requests = tokio::io::BufReader::new(requests);
            loop {
                let mut line = String::new();
                if requests.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                let reply =
                    serde_json::json!({"id":request["id"],"ok":true,"result":{"running":false}});
                replies
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        let mut runtime =
            mygs_store_steam::standalone::Runtime::over(Box::new(input), Box::new(output));
        let (window, shown) = tokio::sync::watch::channel(mss_media::GameReadyState::Waiting);
        let showing = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(5500)).await;
            window.send(mss_media::GameReadyState::Mapped).unwrap();
            window
        });
        let start = Instant::now();
        reached_steam(
            Some(&mut runtime),
            Some(620),
            Some(shown.clone()),
            no_program(),
            Instant::now(),
            far(),
        )
        .await
        .unwrap();
        // The window ends the wait between checks at once, not at the next check.
        assert_eq!(start.elapsed(), Duration::from_millis(5500));
        assert!(runtime.usable());
        let _window = showing.await.unwrap();
        // Without the window the same core means not started.
        let (_window, waiting) = tokio::sync::watch::channel(mss_media::GameReadyState::Waiting);
        let error = reached_steam(
            Some(&mut runtime),
            Some(620),
            Some(waiting),
            no_program(),
            Instant::now(),
            far(),
        )
        .await
        .unwrap_err();
        assert!(matches!(
            error.downcast_ref(),
            Some(GameReadyTimeout::NotStarted)
        ));
        // The refused launch abandons its core.
        assert!(!runtime.usable());
    }

    /// The window maps while the check runs: the last answer at the limit keeps the core in
    /// step and the game started; a check that never answers leaves no core for its saves.
    #[tokio::test(start_paused = true)]
    async fn a_window_shown_during_the_check_passes_only_over_a_core_in_step() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        for answers in [true, false] {
            let (input, requests) = tokio::io::duplex(4096);
            let (mut replies, output) = tokio::io::duplex(4096);
            let (window, shown) = tokio::sync::watch::channel(mss_media::GameReadyState::Waiting);
            let limit = Instant::now() + mygs_store_steam::standalone::START_LIMIT;
            let core = tokio::spawn(async move {
                let mut requests = tokio::io::BufReader::new(requests);
                loop {
                    let mut line = String::new();
                    if requests.read_line(&mut line).await.unwrap() == 0 {
                        break;
                    }
                    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                    if Instant::now() >= limit {
                        window.send(mss_media::GameReadyState::Mapped).unwrap();
                        if !answers {
                            std::future::pending::<()>().await;
                        }
                    }
                    let reply = serde_json::json!({"id":request["id"],"ok":true,"result":{"running":false}});
                    replies
                        .write_all(format!("{reply}\n").as_bytes())
                        .await
                        .unwrap();
                }
            });
            let mut runtime =
                mygs_store_steam::standalone::Runtime::over(Box::new(input), Box::new(output));
            let result = reached_steam(
                Some(&mut runtime),
                Some(620),
                Some(shown),
                no_program(),
                Instant::now(),
                far(),
            )
            .await;
            assert_eq!(result.is_ok(), answers);
            assert_eq!(runtime.usable(), answers);
            core.abort();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn game_ready_is_immediate_for_an_old_compositor() {
        let now = Instant::now();
        wait_for_game_ready(None, now + Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(Instant::now(), now);
    }

    #[tokio::test(start_paused = true)]
    async fn a_first_frame_releases_game_ready_before_the_deadline() {
        let (send, events) = tokio::sync::watch::channel(mss_media::GameReadyState::Mapped);
        let start = Instant::now();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            send.send(mss_media::GameReadyState::Presented).unwrap();
        });
        wait_for_game_ready(Some(events), game_ready_deadline(start))
            .await
            .unwrap();
        assert_eq!(start.elapsed(), Duration::from_secs(60));
    }
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn game_ready_progress_extends_startup_once() {
    let mut budget = Budget::new(false);
    assert!(budget.observe_ready_wait().is_err());
    budget.observe(Phase::Preparing).unwrap();
    budget.observe(Phase::Starting).unwrap();
    let startup = Instant::now();
    tokio::time::advance(Duration::from_secs(12)).await;
    budget.observe_ready_wait().unwrap();
    assert_eq!(budget.deadline, startup + Duration::from_secs(120));
    tokio::time::advance(Duration::from_secs(48)).await;
    budget.observe_ready_wait().unwrap();
    assert_eq!(budget.deadline, startup + Duration::from_secs(120));
    tokio::time::advance(Duration::from_secs(60)).await;
    assert!(budget.observe_ready_wait().is_err());
}
