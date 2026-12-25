//! Follows the size a game really renders. The size reporters write the size of the
//! game's Vulkan swapchain or OpenGL back buffer to a file; a size that holds three seconds is
//! acted on by [`decide`]. The play overlay's Resolution and the answer to the question arrive
//! as a live `display.resolution` request ([`resolution_request`]). Gamescope sessions change
//! through the product Gamescope's `MYGS_OUTPUT_MODE` root property; a hand-over and the live
//! frame rate use the same step ([`apply_mode`]).
#[path = "game_follow/output.rs"]
mod output;
use super::{
    Host,
    codec_change::Screen as Attachment,
    follow_guard::{self, Report, Verdict},
    live_apply::write_result,
    live_events,
};
use anyhow::{Context, Result, ensure};
use mss_capture::OutputMode;
use mss_transport::quinn;
use mygs_host::{
    StreamTarget,
    live_settings::{Layer, LiveFailure, LiveResult},
    runtime::RunningGame,
};
use mygs_store_contract::codes;
use output::apply_mode;
use serde_json::{Map, Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

/// Host and receiver capability: the receiver reads `resolution.status` (its `ask` is always false).
pub(super) const CAPABILITY: &str = "resolution-follow-v1";
const KEY: &str = "display.resolution";

/// The game's screen at launch, from the device's request before the host's
/// stream size replaced its size: the full screen the device sends; else a Follow launch's size
/// (its full screen) or the screen saved at the device's last attach; else the larger of
/// the saved screen and the asked size, so a stale saved screen never shrinks the game.
/// `None` (`keep`: an emulator extension or a stream-sized window) gives the stream size.
pub(super) fn launch_game_screen(
    keep: bool,
    asked: Option<&StreamTarget>,
    stored: Option<(u32, u32)>,
) -> Option<(u32, u32)> {
    if keep {
        return None;
    }
    if let Some([width, height]) = asked.and_then(|target| target.screen) {
        return Some((width, height));
    }
    let requested = asked.map(|target| (target.width, target.height));
    if asked.is_some_and(|target| target.follow_game) {
        return requested.or(stored);
    }
    stored
        .into_iter()
        .chain(requested)
        .max_by_key(|&(width, height)| u64::from(width) * u64::from(height))
}

/// The game's screen on a plain Streamscope session: the device's full screen, grown only when
/// the stream `output` times the render scale is taller.
fn full_screen(limit: (u32, u32), output: (u32, u32), render_scale: u32) -> (u32, u32) {
    mss_media::GameRender {
        scale: render_scale,
        screen: Some(limit),
        ..Default::default()
    }
    .game_size(output.0, output.1)
}

/// The full screen for `game` at its current output; a game whose screen stays as launched
/// (Tricky Towers) keeps it.
// shortcut: a live change that grows the output weighs render scale against the old output;
// the next raise corrects it. Pass the new output if render scale above 100 needs it at once.
fn full_game_screen(game: &RunningGame, limit: (u32, u32)) -> (u32, u32) {
    // A receiver that lists no screen only gives its asked size as the limit: keep the launch screen.
    if game.keep_game_screen || game.screen_size().is_none() {
        return game.game_screen_size.unwrap_or(limit);
    }
    let output = game
        .screen_modes()
        .map_or(limit, |(_, current)| (current.width, current.height));
    full_screen(limit, output, game.render_scale)
}

/// Whether the game's screen is raised to `full` now: the screen's events are open, its screen
/// is not `full` yet, it has run [`FULL_SCREEN_AFTER`] and no failed raise is waiting.
fn full_raise_due(
    subscribed: bool,
    game_screen: Option<(u32, u32)>,
    full: (u32, u32),
    running: Option<Duration>,
    retry_wait_over: bool,
) -> bool {
    subscribed
        && game_screen != Some(full)
        && running.is_some_and(|running| running >= FULL_SCREEN_AFTER)
        && retry_wait_over
}

/// How long a screen runs before its game screen is raised, so a hand-over's own resize
/// (`follow_device`, up to five seconds) goes first.
const FULL_SCREEN_AFTER: Duration = Duration::from_secs(6);

/// The wait before the next raise after `failures` failed ones in a row: 2 s, doubling, at most 60 s.
fn full_screen_backoff(failures: u32) -> Duration {
    Duration::from_secs((2u64 << failures.min(5)).min(60))
}

pub(super) fn spawn(host: Arc<Mutex<Host>>) {
    tokio::spawn(async move {
        // A report left by a game that ran under an earlier host says nothing about the next one.
        if let Some(report) = mygs_host::runtime::game_size_report() {
            let _ = std::fs::remove_file(report);
        }
        let mut state = Follow::default();
        loop {
            tokio::time::sleep(tick_wait(state.key.is_some())).await;
            state.tick(&host).await;
        }
    });
}

/// The wait before the next tick: a quarter second while a screen plays, a second without one.
/// A new screen is seen up to 0.75 s later, and its grace and raise times start from there.
fn tick_wait(following: bool) -> Duration {
    Duration::from_millis(if following { 250 } else { 1000 })
}

/// The game's own Resolution on the playing device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// `auto`: the stream follows the game.
    Auto,
    /// A size or Current display chosen for this game.
    Fixed,
    /// No value for this game: Settings decides.
    Settings,
}

impl Mode {
    fn from_value(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some("auto") => Mode::Auto,
            Some(_) => Mode::Fixed,
            None => Mode::Settings,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Fixed => "fixed",
            Mode::Settings => "settings",
        }
    }
}

/// What to do once the game's size has held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Keep,
    Follow,
    /// Follow, and the game's value becomes `auto`.
    BecomeAuto,
}

/// The owner's rules, on heights: the device owns the shape.
/// Whether Settings follows a game taller than the stream. Not in a take-over: the game
/// keeps the host's screen there, taller than the device's, and is barred in the device's shape.
fn can_grow(lists: bool, take_over: bool) -> bool {
    lists && !take_over
}

/// How large Settings lets the stream grow: the device's screen, or the fixed Resolution chosen
/// in Settings when it is smaller (the size the device asked for at the start of this screen).
fn settings_cap(limit: (u32, u32), asked: Option<(u32, u32)>) -> (u32, u32) {
    asked.map_or(limit, |(width, height)| {
        (width.min(limit.0), height.min(limit.1))
    })
}

/// A taller game is followed with no question up to `cap_height` ([`settings_cap`]); a stream already that tall keeps its size and the picture is scaled into it.
fn decide(
    mode: Mode,
    game_height: u32,
    stream_height: u32,
    cap_height: u32,
    can_grow: bool,
) -> Step {
    match mode {
        Mode::Auto => Step::Follow,
        Mode::Fixed => Step::Keep,
        Mode::Settings if game_height < stream_height => Step::BecomeAuto,
        Mode::Settings if game_height > stream_height && stream_height < cap_height && can_grow => {
            Step::Follow
        }
        Mode::Settings => Step::Keep,
    }
}

/// The session and screen the rules last looked at, and what they know of them.
#[derive(Default)]
struct Follow {
    /// Instance id and screen connection; a change reloads the device's values.
    key: Option<(String, usize)>,
    place: Option<Place>,
    /// The size the device asked for when this screen began: its Settings Resolution.
    asked: Option<(u32, u32)>,
    mode: Option<Mode>,
    seen: Option<(Report, Instant)>,
    /// When this session and screen began: sizes count only after [`GAME_START_GRACE`].
    began: Option<Instant>,
    /// The game's value as last read from the store, and whether the session still follows its
    /// launch; a change in either (a pick in the overlay) decides from the next tick.
    stored: Option<(Mode, bool)>,
    /// The settled report, and whether it was acted on.
    game: Option<Report>,
    handled: bool,
    /// The program followed last.
    followed: Option<String>,
    /// A size the game reported as its answer to a screen change is weighed again from here.
    retry_at: Option<Instant>,
    /// The game sizes followed for this program, oldest first.
    follows: Vec<(u32, u32)>,
    /// The game sent the screen back to a size it had left: a game that answers every screen
    /// change with another size is held, or the stream would resize forever.
    holding: bool,
    sent: Option<Value>,
    /// When the game screen may be raised to the device's full size again, and the failed
    /// raises in a row.
    full_retry_at: Option<Instant>,
    full_failures: u32,
    /// The device screen saved for this screen ([`launch_game_screen`]).
    saved_screen: Option<(u32, u32)>,
}

/// Where the running game's values for the playing device are kept.
#[derive(Clone)]
struct Place {
    clients: std::path::PathBuf,
    device: String,
    game: String,
}

/// A reported size must hold this long before the stream moves, so a window that only flashes
/// by does not move it.
const GAME_SIZE_SETTLE: Duration = Duration::from_secs(3);

/// A game's answer to our screen change must not start a resize loop.
const GAME_SCREEN_REACTION: Duration = Duration::from_secs(15);

/// Games open a small window while they start (Portal 2: 640x480 for its first seconds), so no
/// size counts before the session has run this long.
const GAME_START_GRACE: Duration = Duration::from_secs(15);

/// A reported size counts once it has held [`GAME_SIZE_SETTLE`] and the session is past
/// [`GAME_START_GRACE`].
fn counts(held: Duration, running: Duration) -> bool {
    held >= GAME_SIZE_SETTLE && running >= GAME_START_GRACE
}

// An adopted game has no file reporter. Even before its first render event, never
// use a report left by another game.
enum SizeSource {
    File,
    Streamscope(Option<(u32, u32)>),
}

impl SizeSource {
    fn current(h: &Host) -> Self {
        match &h.management.local_remote {
            Some(remote) => Self::Streamscope(remote.render_size()),
            None => Self::File,
        }
    }

    fn report(self) -> Option<Report> {
        match self {
            Self::Streamscope(size) => size.map(|size| Report {
                size,
                program: None,
            }),
            Self::File => mygs_host::runtime::game_size_report()
                .and_then(|path| std::fs::read_to_string(path).ok())
                .and_then(|text| follow_guard::parse_report(&text)),
        }
    }
}

fn reported_size(h: &Host) -> Option<(u32, u32)> {
    SizeSource::current(h).report().map(|report| report.size)
}

fn store_value(place: &Place, value: &str) -> Result<()> {
    mygs_host::host_library::update_game_values(
        &place.clients,
        &place.device,
        &place.game,
        |values| {
            values.insert(KEY.into(), Value::from(value));
        },
    )?;
    Ok(())
}

/// The mode a stored value gives. A launch that follows the game is Auto until
/// a pick in the overlay ends it ([`end_follow_launch`]); the launch flag itself is never saved,
/// so a later launch with a fixed size is not followed.
fn mode_for(stored: Mode, follow_launch: bool) -> Mode {
    if follow_launch { Mode::Auto } else { stored }
}

/// A Resolution picked during play ends the session's follow launch, even when the pick equals
/// the value already stored (the screen's own size is stored as `current` either way).
fn end_follow_launch(target: &mut Option<StreamTarget>, value: &str) {
    if value != "keep"
        && let Some(target) = target
    {
        target.follow_game = false;
    }
}

/// The playing screen, its device and the running game, under the host lock.
fn current_place(h: &Host) -> Option<((String, usize), Place, bool)> {
    let connection = h.owner_connection?;
    let running = h.running.as_ref()?;
    let device = h.management.peers.get(&connection)?.0.clone();
    let game = h.management.game_id.clone()?;
    Some((
        (running.instance_id.clone(), connection),
        Place {
            clients: h.profile.join("clients"),
            device,
            game,
        },
        h.management
            .stream_target
            .is_some_and(|target| target.follow_game),
    ))
}

impl Follow {
    async fn tick(&mut self, host: &Arc<Mutex<Host>>) {
        let (current, source, asked) = {
            let h = host.lock().await;
            let asked = h
                .management
                .stream_target
                .map(|target| (target.width, target.height));
            (current_place(&h), SizeSource::current(&h), asked)
        };
        let Some((key, place, follow_launch)) = current else {
            *self = Follow::default();
            return;
        };
        if self.key.as_ref() != Some(&key) {
            // A new session or a new screen: that device's values decide from now on, and the
            // size already reported is weighed again under them.
            *self = Follow {
                key: Some(key),
                asked,
                began: Some(Instant::now()),
                ..Follow::default()
            };
        }
        // A Resolution picked in the overlay is saved by the live request: the rules and the
        // status take it at once, and the current size is weighed again under it.
        let stored = Mode::from_value(
            mygs_host::host_library::read_game_values(&place.clients, &place.device, &place.game)
                .unwrap_or_default()
                .get(KEY),
        );
        self.take_stored(stored, follow_launch);
        self.keep_full_game_screen(host, &place).await;
        self.place = Some(place);
        self.settle(source.report());
        let due = self.retry_at.is_none_or(|at| Instant::now() >= at);
        if let Some(report) = self.game.clone().filter(|_| !self.handled && due) {
            self.handled = true;
            self.retry_at = None;
            self.act(host, report).await;
        }
        self.publish(host).await;
    }

    /// Saves the screen the device lists once per attach and gives the game a screen of that
    /// full size once the screen's events are open, when the launch could not.
    /// A device that lists no screen keeps the game screen it launched with.
    async fn keep_full_game_screen(&mut self, host: &Arc<Mutex<Host>>, place: &Place) {
        let (current, limit, full, own, attachment) = {
            let h = host.lock().await;
            let Some(connection) = h.owner_connection else {
                return;
            };
            let Some(game) = h.running.as_ref().filter(|game| {
                game.attachment_on(connection)
                    && game.plain_gamescope()
                    && game.codec_source().is_some()
            }) else {
                return;
            };
            let (Some(limit), Some((_, current))) = (game.screen_size(), game.screen_modes())
            else {
                return;
            };
            let full = full_game_screen(game, limit);
            let subscribed = h.management.events_for(connection).is_some();
            let due = full_raise_due(
                subscribed,
                game.game_screen_size,
                full,
                self.began.map(|began| began.elapsed()),
                self.full_retry_at.is_none_or(|at| Instant::now() >= at),
            );
            // The host's own player is no device to remember: its id is new for each grant.
            let own = h.self_stream(&place.device).is_some();
            (
                due.then_some(current),
                limit,
                full,
                own,
                Attachment::new(connection, game),
            )
        };
        if !own && self.saved_screen != Some(limit) {
            self.saved_screen = Some(limit);
            if let Err(error) = mygs_host::host_library::remember_device_screen(
                &place.clients,
                &place.device,
                limit,
            ) {
                mygs_library::log::line("video", &format!("device screen not saved: {error:#}"));
            }
        }
        let Some(current) = current else {
            return;
        };
        let screen = Screen {
            output: (current.width, current.height),
            game: Some(full),
        };
        let result = apply_mode(host, &attachment, current, Some(screen), None).await;
        let outcome = match &result {
            Ok(()) => Some("applied".to_owned()),
            // One line per failure streak, not per retry.
            Err(error) if self.full_failures == 0 => {
                Some(format!("failed, retried with a growing wait: {error:#}"))
            }
            Err(_) => None,
        };
        if result.is_ok() {
            self.full_failures = 0;
            self.full_retry_at = None;
        } else {
            self.full_retry_at = Some(Instant::now() + full_screen_backoff(self.full_failures));
            self.full_failures = self.full_failures.saturating_add(1);
        }
        if let Some(outcome) = outcome {
            mygs_library::log::line(
                "video",
                &format!(
                    "full game screen {}x{} under output {}x{}: {outcome}",
                    full.0, full.1, current.width, current.height
                ),
            );
        }
    }

    /// Decides the mode again when the stored value or the session's follow launch changed.
    fn take_stored(&mut self, stored: Mode, follow_launch: bool) {
        if self.stored != Some((stored, follow_launch)) {
            self.mode = Some(mode_for(stored, follow_launch));
            self.stored = Some((stored, follow_launch));
            self.handled = false;
            self.follows.clear();
            self.holding = false;
        }
    }

    /// Takes the reported size once it has held [`GAME_SIZE_SETTLE`].
    fn settle(&mut self, report: Option<Report>) {
        let Some(report) = report else {
            self.seen = None;
            return;
        };
        match &self.seen {
            Some((seen, since)) if *seen == report => {
                let running = self.began.map_or(Duration::ZERO, |began| began.elapsed());
                if counts(since.elapsed(), running) && self.game.as_ref() != Some(&report) {
                    self.game = Some(report);
                    self.handled = false;
                }
            }
            _ => self.seen = Some((report, Instant::now())),
        }
    }

    async fn act(&mut self, host: &Arc<Mutex<Host>>, report: Report) {
        let (Some(mode), Some(place)) = (self.mode, self.place.clone()) else {
            return;
        };
        if mode == Mode::Fixed {
            let value = mygs_host::host_library::read_game_values(
                &place.clients,
                &place.device,
                &place.game,
            )
            .unwrap_or_default()
            .get(KEY)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
            mygs_library::log::line(
                "video",
                &format!(
                    "game renders {}x{}: kept: fixed resolution {value}",
                    report.size.0, report.size.1
                ),
            );
            return;
        }
        let size = report.size;
        let (stream_height, can_grow, limit, game_program, plain) = {
            let h = host.lock().await;
            let Some(game) = h.running.as_ref() else {
                return;
            };
            let Some((_, current)) = game.screen_modes() else {
                return;
            };
            let Some(limit) = screen_limit(game) else {
                return;
            };
            let program = h.management.game_program.clone();
            (
                current.height,
                can_grow(
                    game.screen_lists(CAPABILITY),
                    h.management.local_remote.is_some(),
                ),
                limit,
                program,
                game.plain_gamescope(),
            )
        };
        let started = Instant::now();
        let drawn_by = report
            .program
            .as_deref()
            .map_or_else(String::new, |program| format!(" by {program}"));
        let log = |outcome: &str| {
            mygs_library::log::line(
                "video",
                &format!(
                    "game renders {}x{}{drawn_by} ({} mode): {outcome} after {} ms",
                    size.0,
                    size.1,
                    mode.name(),
                    started.elapsed().as_millis()
                ),
            )
        };
        let verdict =
            follow_guard::verdict(&report, game_program.as_deref(), self.followed.as_deref());
        let changed = verdict == Verdict::FullSize(follow_guard::PROGRAM_CHANGED);
        match verdict {
            Verdict::Weigh => {}
            Verdict::FullSize(why) if mode == Mode::Auto => {
                if changed {
                    self.follows.clear();
                    self.holding = false;
                }
                let result = follow_size(host, limit, false).await;
                // The new program counts as followed only once the screen is back to full size,
                // so a retry after a wait repeats the full-size step first.
                let back = matches!(result, Ok(Ok(_)));
                let outcome = self.followed_outcome(result);
                if back && changed {
                    // The new program's own size is weighed on the next tick.
                    self.followed = report.program.clone();
                    self.handled = false;
                }
                return log(&format!("{why}, back to full size: {outcome}"));
            }
            // Settings keeps its size: the new program is weighed as any.
            Verdict::FullSize(follow_guard::PROGRAM_CHANGED) => {
                self.followed = report.program.clone();
                self.follows.clear();
                self.holding = false;
            }
            Verdict::Ignore(why) | Verdict::FullSize(why) => return log(why),
        }
        let cap = settings_cap(limit, self.asked);
        let step = decide(mode, size.1, stream_height, cap.1, can_grow);
        let outcome = match step {
            Step::Keep => return,
            Step::Follow | Step::BecomeAuto => {
                if step == Step::BecomeAuto {
                    match store_value(&place, "auto") {
                        Ok(()) => {
                            self.mode = Some(Mode::Auto);
                            // Settings decided, so this session has no follow launch.
                            self.stored = Some((Mode::Auto, false));
                        }
                        Err(error) => mygs_library::log::line(
                            "video",
                            &format!("follow the game not saved: {error:#}"),
                        ),
                    }
                }
                if self.holding {
                    return log("the game changes size with every screen change, kept");
                }
                let returning = returns_to_left_size(&self.follows, size, plain);
                // A game that answers every screen change gets the device's full screen.
                // Settings never grows the stream past its own Resolution.
                let goal = if mode == Mode::Settings {
                    fit_inside(size, cap)
                } else {
                    size
                };
                let followed = follow_size(host, goal, returning).await;
                if matches!(followed, Ok(Ok(_))) {
                    self.followed = report.program.clone();
                    self.follows.push(size);
                    self.holding = returning;
                }
                self.followed_outcome(followed)
            }
        };
        log(&outcome);
    }

    /// The log words for a follow step; a size that may answer a screen change is weighed
    /// again after the reaction window.
    fn followed_outcome(
        &mut self,
        followed: Result<std::result::Result<String, Duration>>,
    ) -> String {
        match followed {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(wait)) => {
                self.handled = false;
                self.retry_at = Some(Instant::now() + wait);
                format!(
                    "game answered the screen change, weighed again in {} s",
                    wait.as_secs()
                )
            }
            Err(error) => format!("not followed: {error:#}"),
        }
    }

    /// The screen hears the state once per change, when its receiver reads it.
    async fn publish(&mut self, host: &Arc<Mutex<Host>>) {
        let Some(mode) = self.mode else { return };
        let h = host.lock().await;
        let Some(connection) = h.owner_connection else {
            return;
        };
        let Some(game) = h.running.as_ref().filter(|g| g.attachment_on(connection)) else {
            return;
        };
        if !game.screen_lists(CAPABILITY) {
            return;
        }
        let Some((_, current)) = game.screen_modes() else {
            return;
        };
        let Some(events) = h.management.events_for(connection) else {
            return;
        };
        let status = status_event(
            mode,
            self.game.as_ref().map(|report| report.size),
            (current.width, current.height),
        );
        if self.sent.as_ref() == Some(&status) {
            return;
        }
        if events.publish_value(status.clone()).is_err() {
            return; // The writer is busy: the next tick says it again.
        }
        self.sent = Some(status);
    }
}

/// `ask` stays false for receivers that still read it: the host no longer asks.
fn status_event(mode: Mode, game: Option<(u32, u32)>, stream: (u32, u32)) -> Value {
    json!({
        "type": "resolution.status",
        "mode": mode.name(),
        "game": game.map(|(w, h)| json!([w, h])),
        "stream": [stream.0, stream.1],
        "ask": false,
    })
}

/// The largest the stream may be for this screen: its own display when its receiver lists it,
/// else the size it asked for.
fn screen_limit(game: &RunningGame) -> Option<(u32, u32)> {
    let (device, _) = game.screen_modes()?;
    Some(game.screen_size().unwrap_or((device.width, device.height)))
}

/// Follows the game's reported size, or returns how long to wait when the size may be the game's
/// answer to a screen change. Gamescope keeps the device's output shape and limits, and only
/// the output follows: the game's screen stays [`full_game_screen`]. For a
/// matching aspect the output uses the game's height; for a different aspect it holds the
/// whole picture with centered bars as needed.
/// Native streams the game's own picture fitted inside the device's screen.
async fn follow_size(
    host: &Arc<Mutex<Host>>,
    size: (u32, u32),
    full: bool,
) -> Result<std::result::Result<String, Duration>> {
    let (mode, screen, attachment) = {
        let h = host.lock().await;
        let game = h.running.as_ref().context("no game is streaming")?;
        let (_, current) = game.screen_modes().context("no screen")?;
        let limit = screen_limit(game).context("no screen")?;
        let size = follow_goal(size, limit, full);
        let full_screen = full_game_screen(game, limit);
        let since_change = game
            .last_game_screen_change
            .map(|(_, changed_at)| changed_at.elapsed());
        match follow_decision(
            current,
            limit,
            full_screen,
            size,
            game.plain_gamescope(),
            game.game_screen_size,
            since_change,
        ) {
            FollowDecision::Unchanged => {
                return Ok(Ok(format!(
                    "unchanged {}x{}",
                    current.width, current.height
                )));
            }
            FollowDecision::Wait(wait) => return Ok(Err(wait)),
            FollowDecision::Apply(mode, screen) => (
                mode,
                screen,
                Attachment::new(h.owner_connection.context("no screen")?, game),
            ),
        }
    };
    apply_mode(host, &attachment, mode, screen, None).await?;
    Ok(Ok(format!(
        "{}x{} {} applied{}",
        mode.width,
        mode.height,
        mode.fps,
        if screen.is_some() {
            ""
        } else {
            ", stream only (Native)"
        }
    )))
}

#[derive(Debug, PartialEq)]
enum FollowDecision {
    Unchanged,
    /// The size may answer a screen change: weigh it again after this long.
    Wait(Duration),
    Apply(OutputMode, Option<Screen>),
}

fn follow_decision(
    current: OutputMode,
    limit: (u32, u32),
    full: (u32, u32),
    size: (u32, u32),
    plain: bool,
    current_game_screen: Option<(u32, u32)>,
    since_change: Option<Duration>,
) -> FollowDecision {
    let Some((mode, screen)) =
        follow_target(current, limit, full, size, plain, current_game_screen)
    else {
        return FollowDecision::Unchanged;
    };
    match reaction_wait(since_change).filter(|_| current_game_screen.is_some()) {
        Some(wait) => FollowDecision::Wait(wait),
        None => FollowDecision::Apply(mode, screen),
    }
}

/// `full` is the game screen of a plain Gamescope session ([`full_game_screen`]).
fn follow_target(
    current: OutputMode,
    limit: (u32, u32),
    full: (u32, u32),
    size: (u32, u32),
    plain: bool,
    current_game_screen: Option<(u32, u32)>,
) -> Option<(OutputMode, Option<Screen>)> {
    let screen = plain.then(|| gamescope_follow(limit, full, size));
    let (width, height) = screen.map_or_else(|| fit_inside(size, limit), |screen| screen.output);
    // A game screen that is not the full one is raised, also when the output stays the same.
    let game_screen_changed = current_game_screen
        .zip(screen.and_then(|screen| screen.game))
        .is_some_and(|(game_screen, target)| game_screen != target);
    if (width, height) == (current.width, current.height) && !game_screen_changed {
        return None;
    }
    Some((
        OutputMode {
            width,
            height,
            ..current
        },
        screen,
    ))
}

/// The size to follow: the game's, or the device's full screen for a game held because it
/// answers every screen change (in a screen of its own shape it draws another shape again).
fn follow_goal(size: (u32, u32), limit: (u32, u32), full: bool) -> (u32, u32) {
    if full { limit } else { size }
}

/// The game asks again for a size the screen already followed and then left: it answers each
/// screen change with another size (Rise of the Tomb Raider alternates 2560x1080 and 3840x2160).
/// On Streamscope a follow changes only the stream output, so the game cannot answer it and a
/// return is the player's choice.
fn returns_to_left_size(follows: &[(u32, u32)], size: (u32, u32), plain: bool) -> bool {
    !plain && follows.contains(&size) && follows.last() != Some(&size)
}

/// Any size the game reports soon after MyGS changed its screen may answer that change (a game
/// can lose its saved mode on a new screen), so it waits out the rest of the window; a size the
/// game still renders after it is its own.
fn reaction_wait(since_change: Option<Duration>) -> Option<Duration> {
    since_change
        .and_then(|elapsed| GAME_SCREEN_REACTION.checked_sub(elapsed))
        .filter(|left| !left.is_zero())
}

/// Capture ownership at admission, before the reply task can yield to a hand-over.
pub(super) struct Request<T> {
    attachment: Attachment,
    value: T,
}

/// A live request holding only `display.resolution`, from the playing screen.
pub(super) fn resolution_request(
    h: &Host,
    peer: &quinn::Connection,
    device: &str,
    values: &Map<String, Value>,
) -> Option<Request<String>> {
    let value = values.get(KEY).filter(|_| values.len() == 1)?.as_str()?;
    let fits = value == "keep"
        || mygs_library::settings_registry::check_write(
            KEY,
            mygs_library::settings_registry::Scope::GameOnDevice,
            true,
            &Value::from(value),
        )
        .is_ok();
    let connection = peer.stable_id();
    let game = h.running.as_ref()?;
    (fits
        && live_events::owns_session(h, connection, device)
        && game.attachment_on(connection)
        && game.codec_source().is_some())
    .then(|| Request {
        attachment: Attachment::new(connection, game),
        value: value.to_owned(),
    })
}

/// Applies a Resolution chosen during play, saves it as the game's value on this device, and
/// answers the request. `auto` follows the game from now on; `keep` answers No to the question.
pub(super) async fn respond_resolution(
    host: Arc<Mutex<Host>>,
    Request { attachment, value }: Request<String>,
    send: quinn::SendStream,
) {
    let started = Instant::now();
    let changed = async {
        let (place, target) = {
            let mut h = host.lock().await;
            attachment.running(&mut h)?;
            let (_, place, _) = current_place(&h).context("no game is streaming")?;
            let game = h.running.as_ref().context("the session ended")?;
            let (_, current) = game.screen_modes().context("no screen")?;
            let limit = screen_limit(game).context("no screen")?;
            let target = live_pick(
                &value,
                current,
                limit,
                full_game_screen(game, limit),
                game.plain_gamescope(),
                reported_size(&h).is_some(),
            );
            (place, target)
        };
        // Saved only once applied: a refused size must not become the game's value.
        let moved = target.is_some();
        if let Some((mode, screen)) = target {
            apply_mode(&host, &attachment, mode, Some(screen), None).await?;
        }
        // "keep" is still accepted from older receivers and saves nothing.
        if value != "keep" {
            store_value(&place, &value)?;
        }
        let mut h = host.lock().await;
        attachment.running(&mut h)?;
        end_follow_launch(&mut h.management.stream_target, &value);
        anyhow::Ok(moved)
    }
    .await;
    let outcome = match &changed {
        // A size this device already streams in its own shape changes nothing.
        Ok(false) if !matches!(value.as_str(), "keep" | "auto") => "unchanged".to_owned(),
        Ok(_) => "applied".to_owned(),
        Err(error) => format!("failed: {error:#}"),
    };
    mygs_library::log::line(
        "video",
        &format!(
            "resolution {value} {outcome} after {} ms",
            started.elapsed().as_millis()
        ),
    );
    let result = changed
        .map(|_| LiveResult {
            applied: Default::default(),
            values: Map::from_iter([(KEY.to_owned(), json!(value))]),
            refused: Default::default(),
        })
        .map_err(|_| LiveFailure::new(codes::LIVE_REFUSED, Some(Layer::Capture)));
    let _ = write_result(send, result, false).await;
}

/// What a Resolution picked during play changes: the stream's output
/// only. A plain Gamescope game keeps the full game screen, so Gamescope scales its whole
/// picture into the new output. `auto` with a size report is left to the follow rules; without one the output returns
/// to the device's size. Native keeps its own path: its screen takes the picked size.
fn live_pick(
    value: &str,
    current: OutputMode,
    limit: (u32, u32),
    full: (u32, u32),
    plain: bool,
    reported: bool,
) -> Option<(OutputMode, Screen)> {
    let height = match value {
        "keep" => return None,
        "auto" if reported || !plain => return None,
        "auto" | "current" => limit.1,
        size => size.split_once('x')?.1.parse().ok()?,
    };
    let output = shaped(limit, height);
    if output == (current.width, current.height) {
        return None;
    }
    let mode = OutputMode {
        width: output.0,
        height: output.1,
        ..current
    };
    let game = if plain { full } else { output };
    Some((
        mode,
        Screen {
            output,
            game: Some(game),
        },
    ))
}

/// A size inside the device's, with the game's own aspect ratio, even sides, never enlarged.
pub(super) fn fit_inside(
    (width, height): (u32, u32),
    (max_width, max_height): (u32, u32),
) -> (u32, u32) {
    let (w, h) = (u64::from(width.max(1)), u64::from(height.max(1)));
    let (mw, mh) = (u64::from(max_width), u64::from(max_height));
    if w <= mw && h <= mh {
        return (width / 2 * 2, height / 2 * 2);
    }
    // The tighter side decides.
    let (fw, fh) = if mw * h <= mh * w {
        (mw, mw * h / w)
    } else {
        (mh * w / h, mh)
    };
    ((fw / 2 * 2) as u32, (fh / 2 * 2) as u32)
}

/// What Gamescope gets beside the stream: its output size, and the game's screen (`None`
/// keeps the screen as it is).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Screen {
    output: (u32, u32),
    game: Option<(u32, u32)>,
}

/// The output for a game drawing `game` inside the device's `limit`; the game's screen stays
/// `full`.
fn gamescope_follow(limit: (u32, u32), full: (u32, u32), game: (u32, u32)) -> Screen {
    let (limit_width, limit_height) = (u64::from(limit.0), u64::from(limit.1));
    let scaled_width = u64::from(game.0) * limit_height;
    let scaled_height = u64::from(game.1) * limit_width;
    // Allow one pixel of rounding along either axis in the reported size.
    if scaled_width.abs_diff(scaled_height) <= limit_width.max(limit_height) {
        return Screen {
            output: shaped(limit, game.1),
            game: Some(full),
        };
    }
    // Round up to an even height so shaped cannot round away space the game needs.
    let wanted_height = scaled_width
        .div_ceil(limit_width.max(1))
        .max(u64::from(game.1))
        .next_multiple_of(2)
        .min(limit_height) as u32;
    Screen {
        output: shaped(limit, wanted_height),
        game: Some(full),
    }
}

/// The shape rule: the device owns the picture's shape and its limits, the game owns the
/// detail. `device` is the size the device asked to show; the result has its aspect ratio,
/// the wanted height or the device's when that is lower, even sides, never above the device.
pub(super) fn shaped((device_width, device_height): (u32, u32), wanted_height: u32) -> (u32, u32) {
    let height = wanted_height.min(device_height) / 2 * 2;
    let (w, h) = (u64::from(device_width), u64::from(device_height.max(1)));
    // Rounded to the nearest even width.
    let width = ((u64::from(height) * w + h) / (2 * h) * 2) as u32;
    (width.min(device_width / 2 * 2), height)
}

/// Once the device that continues the game has its stream, Gamescope and the stream take
/// that device's shape, and the game's screen follows the aspect rule when its size is known.
pub(super) fn after_hand_over(host: &Arc<Mutex<Host>>, connection: usize, height: u32) {
    let host = host.clone();
    tokio::spawn(async move {
        let started = Instant::now();
        let outcome = follow_device(&host, connection, height)
            .await
            .unwrap_or_else(|error| format!("failed, the stream keeps its fit: {error:#}"));
        mygs_library::log::line(
            "video",
            &format!(
                "hand-over {outcome} after {} ms",
                started.elapsed().as_millis()
            ),
        );
    });
}

/// After a staged switch (`switch_worker`): the output follows the new lead as after any
/// hand-over, and that rebuild moves the stream onto the new lead's own route.
pub(super) fn after_switch(host: &Arc<Mutex<Host>>, connection: usize, height: u32) {
    let host = host.clone();
    tokio::spawn(async move {
        let started = Instant::now();
        let mode = |h: &Host| {
            h.running
                .as_ref()
                .and_then(|game| game.screen_modes())
                .map(|(_, mode)| (mode.width, mode.height, mode.fps))
        };
        let from = mode(&*host.lock().await);
        let followed = follow_device(&host, connection, height).await;
        let line = match (followed, from, mode(&*host.lock().await)) {
            (Ok(_), Some(from), Some(to)) => {
                mygs_host::screen_switch::resized_line(from, to, started.elapsed())
            }
            (Ok(outcome), ..) => format!("MyGS switch resize {outcome}"),
            (Err(error), ..) => {
                format!("MyGS switch resize failed, the stream keeps its fit: {error:#}")
            }
        };
        mygs_library::log::line("video", &line);
    });
}

/// The output and game screen once the device that continues the game has its stream:
/// `device` is the size it asked to show, `full` the plain game screen ([`full_game_screen`]).
/// `None`: a source-controlled game without a size report keeps its fit.
fn hand_over_screen(
    plain: bool,
    device: (u32, u32),
    full: (u32, u32),
    height: u32,
    fps: u32,
    reported: Option<(u32, u32)>,
) -> Option<(OutputMode, Screen)> {
    let (output, screen) = match (plain, reported) {
        (true, Some(reported)) => {
            let screen = gamescope_follow(device, full, reported);
            (screen.output, screen)
        }
        // A game that reports nothing (OpenGL): Gamescope and stream take the device's shape
        // at the session's height, the game the full screen.
        (true, None) => {
            let output = shaped(device, height);
            (
                output,
                Screen {
                    output,
                    game: Some(full),
                },
            )
        }
        // A source-controlled game keeps its reported picture inside the device shape.
        (false, Some(reported)) => (
            fit_inside(reported, device),
            Screen {
                output: device,
                game: Some(device),
            },
        ),
        (false, None) => return None,
    };
    let mode = OutputMode {
        width: output.0,
        height: output.1,
        fps,
    };
    Some((mode, screen))
}

/// How long a game has to draw at the continuing device's new game screen before that screen
/// is put back.
const GAME_SCREEN_FOLLOW_WAIT: Duration = Duration::from_secs(2);

/// After the continuing device's game screen `applied` replaced `previous`: the screen to put
/// back when the game did not follow it, `None` when it did or nothing can tell.
///
/// The game's window decides when Streamscope reported its size (`window`): the game follows
/// when its window takes the new screen's shape within a pixel. Slime Rancher 2
/// drew a 1920x1080 swapchain that fits a 16:9 screen, but its window stayed 2412x1080 under a
/// 3840x2160 screen, so the picture had bars and the pointer missed the corners. Without a
/// window size the layer report decides: `before` is the size the game drew before the change,
/// `now` after the wait, and a game still drawing `before` at a shape that does not fill the new
/// screen did not follow. One that did not gets `previous` back under the new output, so its
/// picture fits inside the device's shape and the pointer reaches every edge.
fn game_screen_revert(
    applied: Screen,
    previous: Option<(u32, u32)>,
    before: Option<(u32, u32)>,
    now: Option<(u32, u32)>,
    window: Option<(u32, u32)>,
) -> Option<Screen> {
    let (new, previous) = (applied.game?, previous?);
    if new == previous {
        return None;
    }
    let fills = |size: (u32, u32)| {
        let w = u64::from(size.0) * u64::from(new.1);
        let h = u64::from(size.1) * u64::from(new.0);
        w.abs_diff(h) <= u64::from(new.0.max(new.1))
    };
    let followed = match (window, now) {
        (Some(window), _) => fills(window),
        (None, Some(now)) => Some(now) != before || fills(now),
        (None, None) => true,
    };
    (!followed).then_some(Screen {
        output: applied.output,
        game: Some(previous),
    })
}

async fn follow_device(host: &Arc<Mutex<Host>>, connection: usize, height: u32) -> Result<String> {
    // The format event needs the device's session event stream, opened after its Stream reply.
    // shortcut: polls for it for five seconds, hook the subscription when this is product.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut before = (None, None);
    let (mode, screen, attachment) = loop {
        {
            let h = host.lock().await;
            ensure!(h.owner_connection == Some(connection), "the screen left");
            let game = h.running.as_ref().context("the session ended")?;
            let plain = game.plain_gamescope();
            let (device, current) = game
                .screen_modes()
                .filter(|_| game.attachment_on(connection))
                .context("no screen")?;
            let subscribed = h.management.events_for(connection).is_some();
            if subscribed {
                // The attach already took the lower of the session's and the device's rate.
                let fps = current.fps;
                let device = (device.width, device.height);
                // A size under 720 is a launcher's or a start-up window's, not the game's.
                let reported = reported_size(&h).filter(|size| size.1 >= follow_guard::MIN_HEIGHT);
                let full = full_game_screen(game, screen_limit(game).unwrap_or(device));
                let Some((mode, screen)) =
                    hand_over_screen(plain, device, full, height, fps, reported)
                else {
                    return Ok("skipped: this session reports no game size".into());
                };
                if plain {
                    before = (game.game_screen_size, reported);
                }
                break (mode, screen, Attachment::new(connection, game));
            }
        }
        ensure!(
            Instant::now() < deadline,
            "the device opened no session events"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    apply_mode(host, &attachment, mode, Some(screen), None).await?;
    let (previous, drawn) = before;
    let mut game = screen.game.unwrap_or(screen.output);
    if previous.is_some_and(|previous| previous != game) {
        game = follow_or_revert(host, &attachment, mode, screen, previous, drawn).await?;
    }
    Ok(format!(
        "{}x{} {} applied, game screen {}x{}",
        mode.width, mode.height, mode.fps, game.0, game.1
    ))
}

/// Waits [`GAME_SCREEN_FOLLOW_WAIT`] for the game to take its new screen; one that does not
/// gets its old screen back and keeps it for the session. Returns the game screen it ends on.
async fn follow_or_revert(
    host: &Arc<Mutex<Host>>,
    attachment: &Attachment,
    mode: OutputMode,
    screen: Screen,
    previous: Option<(u32, u32)>,
    drawn: Option<(u32, u32)>,
) -> Result<(u32, u32)> {
    tokio::time::sleep(GAME_SCREEN_FOLLOW_WAIT).await;
    let (now, window) = {
        let mut h = host.lock().await;
        let game = attachment.running(&mut h)?;
        let window = game
            .compositor
            .ready_events
            .as_ref()
            .and_then(|events| events.window_size());
        let now = reported_size(&h).filter(|size| size.1 >= follow_guard::MIN_HEIGHT);
        (now, window)
    };
    let drew = match (window, now) {
        (Some((w, h)), _) => format!("window {w}x{h}"),
        (None, Some((w, h))) => format!("{w}x{h}"),
        (None, None) => "no size".into(),
    };
    let new = screen.game.unwrap_or(screen.output);
    let Some(revert) = game_screen_revert(screen, previous, drawn, now, window) else {
        mygs_library::log::line(
            "video",
            &format!(
                "game screen {}x{} kept: the game draws {drew}",
                new.0, new.1
            ),
        );
        return Ok(new);
    };
    let old = revert.game.unwrap_or(revert.output);
    apply_mode(host, attachment, mode, Some(revert), Some(screen)).await?;
    mygs_library::log::line(
        "video",
        &format!(
            "game screen put back to {}x{}: the game still draws {drew} after {} ms",
            old.0,
            old.1,
            GAME_SCREEN_FOLLOW_WAIT.as_millis()
        ),
    );
    Ok(old)
}

/// A live request holding only `display.fps`, from the screen of a plain
/// Gamescope session. Anything else takes the live settings transaction as before.
pub(super) fn fps_request(
    h: &Host,
    peer: &quinn::Connection,
    device: &str,
    values: &Map<String, Value>,
) -> Option<Request<u32>> {
    let connection = peer.stable_id();
    let value = values.get("display.fps").filter(|_| values.len() == 1)?;
    let fps = value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .and_then(|fps| u32::try_from(fps).ok())
        .filter(|fps| mygs_library::settings_registry::valid_play_fps(*fps))?;
    let game = h.running.as_ref()?;
    (live_events::owns_session(h, connection, device)
        && game.attachment_on(connection)
        && game.plain_gamescope())
    .then(|| Request {
        attachment: Attachment::new(connection, game),
        value: fps,
    })
}

// shortcut: no check against the device's display rate (the device lists the rates it offers)
// and nothing is saved on the host (the device stores the value); use the live settings
// transaction when it covers Gamescope sessions.
pub(super) async fn respond_fps(
    host: Arc<Mutex<Host>>,
    Request {
        attachment,
        value: fps,
    }: Request<u32>,
    send: quinn::SendStream,
) {
    let started = Instant::now();
    let changed = async {
        let current = {
            let mut h = host.lock().await;
            attachment
                .running(&mut h)?
                .screen_modes()
                .context("no screen")?
                .1
        };
        if current.fps != fps {
            let screen = Screen {
                output: (current.width, current.height),
                game: None,
            };
            apply_mode(
                &host,
                &attachment,
                OutputMode { fps, ..current },
                Some(screen),
                None,
            )
            .await?;
        }
        anyhow::Ok(())
    }
    .await;
    let outcome = match &changed {
        Ok(()) => "applied".to_owned(),
        Err(error) => format!("failed: {error:#}"),
    };
    mygs_library::log::line(
        "video",
        &format!(
            "display.fps {fps} {outcome} after {} ms",
            started.elapsed().as_millis()
        ),
    );
    let result = changed
        .map(|_| LiveResult {
            applied: mygs_page::standard::Applied {
                fps: Some(fps),
                ..Default::default()
            },
            values: Map::from_iter([("display.fps".to_owned(), json!(fps))]),
            refused: Default::default(),
        })
        .map_err(|_| LiveFailure::new(codes::LIVE_REFUSED, Some(Layer::Capture)));
    let _ = write_result(send, result, false).await;
}

#[cfg(test)]
mod tests {
    #[test]
    fn ticks_once_a_second_without_a_screen_and_four_times_while_one_plays() {
        let minute = super::Duration::from_secs(60);
        assert_eq!(minute.as_millis() / super::tick_wait(false).as_millis(), 60);
        assert_eq!(minute.as_millis() / super::tick_wait(true).as_millis(), 240);
    }

    #[test]
    fn take_over_uses_the_same_settle_and_resolution_decisions() {
        use super::*;
        assert_eq!(SizeSource::Streamscope(None).report(), None);
        let report = SizeSource::Streamscope(Some((1920, 1080)))
            .report()
            .unwrap();
        let mut state = Follow {
            began: Some(Instant::now() - GAME_START_GRACE),
            ..Default::default()
        };
        state.settle(Some(report.clone()));
        assert!(state.game.is_none());
        state.seen.as_mut().unwrap().1 -= GAME_SIZE_SETTLE;
        state.settle(Some(report));
        let game = state.game.unwrap();
        assert_eq!(follow_guard::verdict(&game, None, None), Verdict::Weigh);
        assert_eq!(
            decide(Mode::Fixed, game.size.1, 2160, 2160, true),
            Step::Keep
        );
        assert_eq!(
            decide(Mode::Auto, game.size.1, 2160, 2160, true),
            Step::Follow
        );
        let full = (3840, 2160);
        let current = OutputMode {
            width: 3840,
            height: 2160,
            fps: 60,
        };
        assert_eq!(
            follow_decision(current, full, full, game.size, true, Some(full), None),
            FollowDecision::Apply(
                OutputMode {
                    width: 1920,
                    height: 1080,
                    fps: 60
                },
                Some(Screen {
                    output: game.size,
                    game: Some(full)
                })
            )
        );
    }

    #[test]
    fn a_held_game_gets_the_full_screen() {
        assert_eq!(
            super::follow_goal((2560, 1080), (3840, 2160), false),
            (2560, 1080)
        );
        assert_eq!(
            super::follow_goal((2560, 1080), (3840, 2160), true),
            (3840, 2160)
        );
    }

    #[test]
    fn a_game_that_sends_the_screen_back_to_a_left_size_is_held() {
        let back = |follows: &[(u32, u32)], size| super::returns_to_left_size(follows, size, false);
        assert!(!back(&[], (2560, 1080)));
        assert!(!back(&[(2560, 1080)], (3840, 2160)));
        assert!(!back(&[(2560, 1080)], (2560, 1080)));
        assert!(back(&[(2560, 1080), (3840, 2160)], (2560, 1080)));
        assert!(back(
            &[(3840, 2160), (1920, 1080), (3840, 2160)],
            (1920, 1080)
        ));
        assert!(back(&[(1920, 1080), (2560, 1440)], (1920, 1080)));
    }

    #[test]
    fn on_streamscope_a_return_to_a_left_size_is_followed() {
        use super::{follow_goal, returns_to_left_size as back};
        let limit = (3840, 2160);
        for follows in [
            &[(3840, 2160), (1920, 1080), (3840, 2160)][..],
            &[(1920, 1080), (2560, 1440)][..],
        ] {
            let held = back(follows, (1920, 1080), true);
            assert!(!held);
            assert_eq!(follow_goal((1920, 1080), limit, held), (1920, 1080));
        }
    }

    use super::{
        OutputMode, counts, fit_inside, follow_target, full_screen, full_screen_backoff,
        launch_game_screen, live_pick, shaped,
    };
    use std::time::Duration;

    #[test]
    fn a_start_up_window_does_not_count() {
        let s = Duration::from_secs;
        // Portal 2: 640x480 held 3 s, 6 s into the session.
        assert!(!counts(s(3), s(6)));
        assert!(!counts(s(14), s(14)));
        assert!(counts(s(3), s(15)));
        // Past the grace a size still has to hold.
        assert!(!counts(Duration::from_millis(2900), s(60)));
    }

    #[test]
    fn shape_rule_keeps_the_device_aspect_and_limits() {
        assert_eq!(shaped((2412, 1080), 720), (1608, 720));
        assert_eq!(shaped((3840, 2160), 1080), (1920, 1080));
        // TV at 1440p to a 1080p laptop after a staged switch: the laptop's own size.
        assert_eq!(shaped((1920, 1080), 1440), (1920, 1080));
        assert_eq!(shaped((2412, 1080), 2160), (2412, 1080));
        // Odd sides come out even and inside the device.
        assert_eq!(shaped((1921, 1081), 1081), (1920, 1080));
        assert_eq!(shaped((1920, 1080), 721), (1280, 720));
        assert_eq!(shaped((2400, 1080), 719), (1596, 718));
        // A portrait device keeps its shape too.
        assert_eq!(shaped((1080, 2400), 1200), (540, 1200));
    }

    #[test]
    fn a_live_pick_changes_only_the_output_of_a_plain_gamescope_game() {
        let limit = (3840, 2160);
        let current = OutputMode {
            width: 3840,
            height: 2160,
            fps: 60,
        };
        // The game keeps the device's full screen; Gamescope scales it into the new output.
        for (value, reported) in [("1920x1080", true), ("1280x720", false)] {
            let (mode, screen) = live_pick(value, current, limit, limit, true, reported).unwrap();
            assert_eq!(screen.game, Some(limit), "{value}");
            assert_eq!(screen.output, (mode.width, mode.height), "{value}");
            assert_eq!(mode.fps, 60);
        }
        assert_eq!(
            live_pick("1280x720", current, limit, limit, true, false)
                .unwrap()
                .1
                .output,
            (1280, 720)
        );
        // Render scale above the full screen stays on the game screen.
        let scaled = full_screen(limit, (current.width, current.height), 150);
        assert_eq!(scaled, (5760, 3240));
        let (_, screen) = live_pick("1920x1080", current, limit, scaled, true, true).unwrap();
        assert_eq!(screen.game, Some(scaled));
        // Native keeps its own path.
        let (_, screen) = live_pick("1920x1080", current, limit, limit, false, true).unwrap();
        assert_eq!(screen.game, Some((1920, 1080)));
    }

    #[test]
    fn current_and_auto_bring_a_picked_stream_back_to_the_device_size() {
        let limit = (3840, 2160);
        let picked = OutputMode {
            width: 1280,
            height: 720,
            fps: 60,
        };
        let (mode, screen) = live_pick("current", picked, limit, limit, true, true).unwrap();
        assert_eq!((mode.width, mode.height), limit);
        assert_eq!(screen.game, Some(limit));
        // With no size report the follow rules cannot act, so auto restores the device's size.
        let (mode, screen) = live_pick("auto", picked, limit, limit, true, false).unwrap();
        assert_eq!((mode.width, mode.height), limit);
        assert_eq!(screen.game, Some(limit));
        // With a report the follow rules take over.
        assert!(live_pick("auto", picked, limit, limit, true, true).is_none());
        assert!(live_pick("auto", picked, limit, limit, false, false).is_none());
        assert!(live_pick("keep", picked, limit, limit, true, false).is_none());
        let at_limit = OutputMode {
            width: 3840,
            height: 2160,
            fps: 60,
        };
        assert!(live_pick("current", at_limit, limit, limit, true, false).is_none());
    }

    #[test]
    fn a_wide_phone_gets_only_the_height_of_a_pick() {
        let limit = (2412, 1080);
        let current = OutputMode {
            width: 2412,
            height: 1080,
            fps: 60,
        };
        // 1920x1080 in the phone's shape is the size already streaming.
        assert!(live_pick("1920x1080", current, limit, limit, true, true).is_none());
        let (mode, screen) = live_pick("1280x720", current, limit, limit, true, true).unwrap();
        assert_eq!(screen.output, (1608, 720));
        assert_eq!((mode.width, mode.height), (1608, 720));
    }

    #[test]
    fn gamescope_follow_fits_the_game_in_the_device_shape() {
        // A 21:9 game on a full 16:9 screen changes nothing: Gamescope bars it in the output.
        for (limit, game) in [((3840, 2160), (3840, 1620)), ((2412, 1080), (3840, 1620))] {
            let current = OutputMode {
                width: limit.0,
                height: limit.1,
                fps: 60,
            };
            assert!(follow_target(current, limit, limit, game, true, Some(limit)).is_none());
        }
        for (limit, game, output) in [
            ((3840, 2160), (1920, 1080), (1920, 1080)),
            ((1920, 1200), (1280, 720), (1280, 800)),
            ((3840, 2160), (1921, 1080), (1920, 1080)),
            ((1920, 1200), (1281, 720), (1284, 802)),
        ] {
            let current = OutputMode {
                width: limit.0,
                height: limit.1,
                fps: 60,
            };
            let (mode, screen) =
                follow_target(current, limit, limit, game, true, Some(limit)).unwrap();
            let screen = screen.unwrap();
            assert_eq!((mode.width, mode.height), output, "{limit:?} {game:?}");
            assert_eq!(screen.output, output, "{limit:?} {game:?}");
            // The game's screen is the device's full screen whatever it draws.
            assert_eq!(screen.game, Some(limit), "{limit:?} {game:?}");
        }
    }

    #[test]
    fn follow_raises_a_game_screen_that_is_not_full_even_at_the_same_output() {
        let limit = (3840, 2160);
        let small = OutputMode {
            width: 1920,
            height: 1080,
            fps: 60,
        };
        let (mode, screen) =
            follow_target(small, limit, limit, (1920, 1080), true, Some((1920, 1080))).unwrap();
        assert_eq!(mode, small);
        assert_eq!(screen.unwrap().game, Some(limit));
        assert!(follow_target(small, limit, limit, (1920, 1080), true, Some(limit)).is_none());
        // Render scale is relative to the stream: the full screen is the floor.
        assert_eq!(full_screen(limit, (1920, 1080), 150), limit);
        assert_eq!(full_screen(limit, (1920, 1080), 200), limit);
        let scaled = full_screen(limit, limit, 150);
        assert_eq!(scaled, (5760, 3240));
        assert!(follow_target(small, limit, scaled, (1920, 1080), true, Some(scaled)).is_none());
        assert_eq!(
            follow_target(small, limit, scaled, (1920, 1080), true, Some(limit))
                .unwrap()
                .1
                .unwrap()
                .game,
            Some(scaled)
        );
        // Native fits the picture and leaves the screen to its own path.
        let (mode, screen) =
            follow_target(small, limit, limit, (2560, 1080), false, Some(limit)).unwrap();
        assert_eq!((mode.width, mode.height), (2560, 1080));
        assert_eq!(screen, None);
    }

    #[test]
    fn gamescope_follow_skips_a_screen_only_change_when_the_current_screen_is_unknown() {
        let limit = (3840, 2160);
        let ultrawide = (3840, 1620);
        let current = OutputMode {
            width: limit.0,
            height: limit.1,
            fps: 60,
        };
        assert!(follow_target(current, limit, limit, ultrawide, true, None).is_none());
        assert!(follow_target(current, limit, limit, (1920, 1080), true, None).is_some());
    }

    #[test]
    fn any_report_soon_after_a_mygs_screen_change_waits_out_the_window() {
        let changed = |seconds| Some(Duration::from_secs(seconds));
        assert_eq!(super::reaction_wait(None), None);
        assert_eq!(
            super::reaction_wait(changed(4)),
            Some(Duration::from_secs(11))
        );
        assert_eq!(super::reaction_wait(changed(16)), None);
    }

    #[test]
    fn a_size_inside_the_reaction_window_is_weighed_again_after_it() {
        use super::{FollowDecision, follow_decision};
        // Rayman on a 4K TV: MyGS grew the game screen and the game dropped to 960x540.
        let limit = (3840, 2160);
        let current = OutputMode {
            width: 1920,
            height: 1080,
            fps: 60,
        };
        let screen = Some(limit);
        let at = |seconds| Some(Duration::from_secs(seconds));
        assert_eq!(
            follow_decision(current, limit, limit, (1920, 1080), true, screen, at(2)),
            FollowDecision::Unchanged
        );
        assert_eq!(
            follow_decision(current, limit, limit, (960, 540), true, screen, at(5)),
            FollowDecision::Wait(Duration::from_secs(10))
        );
        // A size the game still renders once the window ends is followed.
        assert!(matches!(
            follow_decision(current, limit, limit, (960, 540), true, screen, at(15)),
            FollowDecision::Apply(OutputMode { height: 540, .. }, _)
        ));
        // A game screen MyGS never changed is followed at once.
        assert!(matches!(
            follow_decision(current, limit, limit, (1280, 720), true, screen, None),
            FollowDecision::Apply(OutputMode { height: 720, .. }, _)
        ));
    }

    #[test]
    fn a_game_picture_fits_inside_the_device_with_its_own_aspect() {
        assert_eq!(fit_inside((1280, 720), (3840, 2160)), (1280, 720));
        assert_eq!(fit_inside((3840, 2160), (2412, 1080)), (1920, 1080));
        assert_eq!(fit_inside((1280, 1024), (1920, 1080)), (1280, 1024));
        assert_eq!(fit_inside((2560, 1080), (1920, 1080)), (1920, 810));
        assert_eq!(fit_inside((1281, 721), (3840, 2160)), (1280, 720));
    }

    #[test]
    fn the_owners_rules_decide_on_the_game_and_stream_heights() {
        use super::{Mode::*, Step::*, decide};
        // Follow the game follows every change, up or down.
        assert_eq!(decide(Auto, 720, 1080, 2160, true), Follow);
        assert_eq!(decide(Auto, 2160, 1080, 2160, true), Follow);
        // A size chosen for the game is kept.
        assert_eq!(decide(Fixed, 720, 2160, 2160, true), Keep);
        assert_eq!(decide(Fixed, 2160, 1080, 2160, true), Keep);
        // Settings: a smaller game is followed and the game becomes Follow the game.
        assert_eq!(decide(Settings, 1080, 2160, 2160, true), BecomeAuto);
        assert_eq!(decide(Settings, 1080, 2160, 2160, false), BecomeAuto);
        // A larger game is followed with no question, only by a device that lists its screen.
        assert_eq!(decide(Settings, 2160, 1080, 2160, true), Follow);
        assert_eq!(decide(Settings, 2160, 1080, 2160, false), Keep);
        assert_eq!(decide(Settings, 1080, 1080, 2160, true), Keep);
    }

    /// Split Fiction saved 3840x2160 on the 4K PC, streamed to a 2412x1080 phone.
    #[test]
    fn a_taller_game_is_followed_up_to_the_device_screen_and_never_asked() {
        use super::{Mode::*, Step::*, decide};
        let phone = (2412, 1080);
        let at = |(width, height): (u32, u32)| OutputMode {
            width,
            height,
            fps: 60,
        };
        // Larger than the device: the stream keeps the device's own size, no question.
        assert_eq!(decide(Settings, 2160, 1080, 1080, true), Keep);
        // From a smaller stream it is followed, and the follow stops at the device's height.
        assert_eq!(decide(Settings, 2160, 720, 1080, true), Follow);
        let (mode, _) =
            follow_target(at((1280, 720)), phone, phone, (3840, 2160), false, None).unwrap();
        assert_eq!(mode.height, 1080);
        assert!(mode.width <= phone.0);
        // Between the stream and the device: followed up, no higher than the device.
        assert_eq!(decide(Settings, 1080, 720, 1080, true), Follow);
        let (mode, _) =
            follow_target(at((1280, 720)), phone, phone, (1920, 1080), false, None).unwrap();
        assert_eq!(mode.height, 1080);
        assert!(mode.width <= phone.0);
        // Smaller: followed down as before.
        assert_eq!(decide(Settings, 720, 1080, 1080, true), BecomeAuto);
    }

    /// A fixed Resolution chosen in Settings is the player's choice: it caps the stream.
    #[test]
    fn a_fixed_settings_resolution_caps_a_taller_game() {
        use super::{Mode::*, Step::*, decide, settings_cap};
        let device = (1920, 1080);
        let fixed = settings_cap(device, Some((1280, 720)));
        assert_eq!(fixed, (1280, 720));
        assert_eq!(decide(Settings, 1080, 720, fixed.1, true), Keep);
        assert_eq!(decide(Settings, 2160, 720, fixed.1, true), Keep);
        assert_eq!(fit_inside((3840, 2160), fixed), (1280, 720));
        // Current screen (or nothing asked): up to the device's screen.
        assert_eq!(settings_cap(device, Some(device)), device);
        assert_eq!(settings_cap(device, None), device);
        assert_eq!(settings_cap(device, Some((3840, 2160))), device);
        assert_eq!(
            decide(Settings, 1080, 720, settings_cap(device, None).1, true),
            Follow
        );
        // Follow the game is never capped by Settings.
        assert_eq!(decide(Auto, 1080, 720, fixed.1, true), Follow);
    }

    /// A take-over keeps the game's screen on the host (Slime Rancher 2, 17 December 2026: on a
    /// 2412x1080 game screen it drew 3057x2160, Settings asked and Auto kept a 3:2 picture).
    #[test]
    fn a_take_over_shows_the_hosts_game_screen_barred_in_the_device_shape() {
        use super::{Mode::*, Step::*, can_grow, decide};
        let (device, host) = ((2412, 1080), (3840, 2160));
        let current = OutputMode {
            width: device.0,
            height: device.1,
            fps: 60,
        };
        // The 16:9 game on the host's screen is barred in the device's output at once: Follow
        // the game changes nothing and the game's screen is never raised to the device's shape.
        assert_eq!(
            follow_target(current, device, host, host, true, Some(host)),
            None
        );
        // Settings does not grow the stream to the host's screen size on the device.
        assert!(can_grow(true, false));
        assert!(!can_grow(true, true));
        assert_eq!(
            decide(Settings, 2160, 1080, 2160, can_grow(true, true)),
            Keep
        );
        // Before: the device-shaped game screen and the game's own answer to it, kept as it was.
        assert_eq!(
            follow_target(current, device, device, (3057, 2160), true, Some(device)),
            None
        );
    }

    #[test]
    fn a_games_value_names_its_mode() {
        use super::Mode;
        use serde_json::json;
        assert_eq!(Mode::from_value(Some(&json!("auto"))), Mode::Auto);
        assert_eq!(Mode::from_value(Some(&json!("1920x1080"))), Mode::Fixed);
        assert_eq!(Mode::from_value(Some(&json!("current"))), Mode::Fixed);
        assert_eq!(Mode::from_value(None), Mode::Settings);
    }

    #[test]
    fn the_status_event_has_exactly_the_receivers_keys() {
        let event = super::status_event(super::Mode::Settings, Some((3840, 2160)), (1920, 1080));
        assert_eq!(
            event,
            serde_json::json!({"type":"resolution.status","mode":"settings",
                "game":[3840,2160],"stream":[1920,1080],"ask":false})
        );
        let unseen = super::status_event(super::Mode::Auto, None, (1920, 1080));
        assert_eq!(unseen["game"], serde_json::Value::Null);
    }

    #[test]
    fn a_follow_launch_follows_only_its_own_session() {
        use super::{Mode::*, mode_for};
        // A follow launch is Auto whatever the device saved.
        assert_eq!(mode_for(Fixed, true), Auto);
        assert_eq!(mode_for(Settings, true), Auto);
        // The next launch without follow keeps the owner's fixed size: nothing was saved.
        assert_eq!(mode_for(Fixed, false), Fixed);
        assert_eq!(mode_for(Settings, false), Settings);
    }

    #[test]
    fn a_pick_of_the_stored_size_ends_a_follow_launch() {
        use super::Mode::*;
        let mut target = Some(mygs_host::StreamTarget {
            width: 3840,
            height: 2160,
            fps: 60,
            quality: None,
            aspect: None,
            fullscreen: None,
            hide_cursor: None,
            refresh_rate: None,
            vrr: None,
            follow_game: true,
            screen: None,
        });
        let mut follow = super::Follow::default();
        // Launched following, with `current` already stored for the game on this device.
        follow.take_stored(Fixed, true);
        assert_eq!(follow.mode, Some(Auto));
        // The answer No to the question is no pick.
        super::end_follow_launch(&mut target, "keep");
        assert!(target.unwrap().follow_game);
        // The owner picks the screen's own size: `current` is stored again, unchanged.
        super::end_follow_launch(&mut target, "current");
        let follow_launch = target.unwrap().follow_game;
        assert!(!follow_launch);
        follow.handled = true;
        follow.take_stored(Fixed, follow_launch);
        assert_eq!(follow.mode, Some(Fixed));
        // The size already reported is weighed again under the pick, and Fixed keeps it.
        assert!(!follow.handled);
        assert_eq!(
            super::decide(Fixed, 1080, 2160, 2160, true),
            super::Step::Keep
        );
    }

    #[test]
    fn the_launch_gives_the_game_the_device_full_screen() {
        let target = |(width, height), follow_game, screen| mygs_host::StreamTarget {
            width,
            height,
            fps: 60,
            quality: None,
            aspect: None,
            fullscreen: None,
            hide_cursor: None,
            refresh_rate: None,
            vrr: None,
            follow_game,
            screen,
        };
        let stored = Some((3840, 2160));
        let fixed = target((1280, 720), false, None);
        // The screen the device sends wins, also over a stale saved one.
        let sent = target((1280, 720), false, Some([2560, 1440]));
        assert_eq!(
            launch_game_screen(false, Some(&sent), stored),
            Some((2560, 1440))
        );
        // Without it: the larger of the saved screen and the asked size.
        assert_eq!(launch_game_screen(false, Some(&fixed), stored), stored);
        assert_eq!(
            launch_game_screen(false, Some(&fixed), None),
            Some((1280, 720))
        );
        let big = target((3840, 2160), false, None);
        assert_eq!(
            launch_game_screen(false, Some(&big), Some((1920, 1080))),
            Some((3840, 2160))
        );
        // A Follow launch's size is the full screen itself.
        let follow = target((2560, 1440), true, None);
        assert_eq!(
            launch_game_screen(false, Some(&follow), stored),
            Some((2560, 1440))
        );
        assert_eq!(launch_game_screen(false, None, stored), stored);
        assert_eq!(launch_game_screen(false, None, None), None);
        // An emulator extension or a stream-sized window keeps the stream size.
        assert_eq!(launch_game_screen(true, Some(&sent), stored), None);
    }

    #[test]
    fn the_full_screen_is_raised_once_the_screen_runs_and_no_retry_waits() {
        use super::{FULL_SCREEN_AFTER, full_raise_due};
        let full = (3840, 2160);
        let small = Some((1280, 720));
        let after = Some(FULL_SCREEN_AFTER);
        assert!(full_raise_due(true, small, full, after, true));
        assert!(
            !full_raise_due(false, small, full, after, true),
            "events not open"
        );
        assert!(
            !full_raise_due(true, Some(full), full, after, true),
            "already full"
        );
        let early = Some(FULL_SCREEN_AFTER - Duration::from_millis(1));
        assert!(
            !full_raise_due(true, small, full, early, true),
            "before 6 s"
        );
        assert!(
            !full_raise_due(true, small, full, None, true),
            "no screen yet"
        );
        assert!(
            !full_raise_due(true, small, full, after, false),
            "inside the backoff"
        );
    }

    #[test]
    fn a_hand_over_keeps_the_game_on_the_full_screen() {
        use super::hand_over_screen;
        let device = (1920, 1080);
        let full = (3840, 2160);
        // A reporting game: the output follows the game inside the new device, the screen is full.
        let (mode, screen) =
            hand_over_screen(true, device, full, 720, 60, Some((1280, 720))).unwrap();
        assert_eq!((mode.width, mode.height, mode.fps), (1280, 720, 60));
        assert_eq!(screen.game, Some(full));
        // No report: the session's height in the device's shape, still the full screen.
        let (mode, screen) = hand_over_screen(true, device, full, 1080, 60, None).unwrap();
        assert_eq!((mode.width, mode.height), (1920, 1080));
        assert_eq!(screen.game, Some(full));
        // A source-controlled game keeps its own path.
        let (mode, screen) =
            hand_over_screen(false, device, full, 1080, 60, Some((2560, 1080))).unwrap();
        assert_eq!((mode.width, mode.height), (1920, 810));
        assert_eq!(screen.game, Some(device));
        assert!(hand_over_screen(false, device, full, 1080, 60, None).is_none());
        // Play here of a phone's 2412x1080 game on a 16:9 4K PC: the
        // output is 16:9 at the game's width, and the game's screen is the PC's own, so a 16:9
        // size the game picks next fills the output before Follow settles.
        let pc = (3840, 2160);
        let (mode, screen) = hand_over_screen(true, pc, pc, 1080, 120, Some((2412, 1080))).unwrap();
        assert_eq!((mode.width, mode.height), (2414, 1358));
        assert_eq!(screen.game, Some(pc));
    }

    /// Phone to this host: Slime Rancher 2 kept drawing the phone's 2412x1080
    /// after its screen became 3840x2160, barred and with the pointer short of the corners.
    #[test]
    fn a_game_that_does_not_follow_its_new_screen_gets_the_old_one_back() {
        use super::{Screen, game_screen_revert};
        let applied = Screen {
            output: (1920, 1080),
            game: Some((3840, 2160)),
        };
        let phone = Some((2412, 1080));
        // Still drawing the old size: the old screen comes back under the new output.
        assert_eq!(
            game_screen_revert(applied, phone, phone, phone, None),
            Some(Screen {
                output: (1920, 1080),
                game: phone,
            })
        );
        // A game that follows keeps the new screen, whatever size it picks.
        for now in [(3840, 2160), (1920, 1080), (2560, 1080)] {
            assert_eq!(
                game_screen_revert(applied, phone, phone, Some(now), None),
                None
            );
        }
        // Nothing tells: no report after the wait, none before, or no old screen.
        assert_eq!(game_screen_revert(applied, phone, phone, None, None), None);
        assert_eq!(game_screen_revert(applied, phone, None, phone, None), None);
        assert_eq!(game_screen_revert(applied, None, phone, phone, None), None);
        // The screen did not change.
        let same = Some((3840, 2160));
        assert_eq!(game_screen_revert(applied, same, same, same, None), None);
        // An old size of the new screen's shape fills it: nothing to put back.
        let tv = Some((2560, 1440));
        let hd = Some((1920, 1080));
        assert_eq!(game_screen_revert(applied, tv, hd, hd, None), None);
        // Slime Rancher 2's own numbers: the swapchain already drew 16:9 (1920x1080), but its
        // window stayed 2412x1080 under the 3840x2160 screen. The window decides: put back.
        assert_eq!(
            game_screen_revert(applied, phone, hd, hd, phone),
            Some(Screen {
                output: (1920, 1080),
                game: phone,
            })
        );
        // Its window takes the new screen while the swapchain stays 1920x1080: kept.
        assert_eq!(
            game_screen_revert(applied, phone, hd, hd, Some((3840, 2160))),
            None
        );
        // A window still at the old size decides even with no layer report.
        assert!(game_screen_revert(applied, phone, None, None, phone).is_some());
    }

    #[test]
    fn a_failed_raise_waits_longer_each_time_up_to_a_minute() {
        let waits: Vec<u64> = (0..8).map(|n| full_screen_backoff(n).as_secs()).collect();
        assert_eq!(waits, [2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(full_screen_backoff(u32::MAX).as_secs(), 60);
    }
}
