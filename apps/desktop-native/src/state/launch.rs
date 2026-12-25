//! The launch step bar and its status line (`launchStrip.ts`), the
//! take-over prompt (`dialogs.ts` `takeOverPrompt`, `views/dialogs/Launch.svelte`) and a
//! failure as the desktop decides on it (`errors.ts` `failureOf`). No iced types.
use crate::i18n::{t, tr, tr_with};
use crate::state::dialogs::{Choice, answers, choice};
use serde_json::{Value, json};

/// The stages a launch goes through, in order; never backwards.
pub const STAGES: [&str; 7] = [
    "checking",
    "starting_steam",
    "signing_in",
    "installing_requirements",
    "syncing_saves",
    "starting_game",
    "playing",
];

/// Until the host names a launch's stages, the stages every launch has.
pub const DEFAULT_STAGES: [&str; 3] = ["checking", "starting_game", "playing"];

/// The one sentence for a failure that carries no words of its own.
pub fn generic_failure() -> &'static str {
    tr("Something went wrong. Try again.")
}

/// A stage that is done once more.
fn again(stage: &str) -> &'static str {
    match stage {
        "checking" => tr("Checking again"),
        "starting_steam" => tr("Starting Steam again"),
        "signing_in" => tr("Signing in again"),
        "installing_requirements" => tr("Installing requirements again"),
        "syncing_saves" => tr("Syncing saves again"),
        _ => tr("Starting game again"),
    }
}

pub fn stage_label(stage: &str) -> &'static str {
    match stage {
        "checking" => tr("Checking"),
        "starting_steam" => tr("Starting Steam"),
        "signing_in" => tr("Signing in"),
        "installing_requirements" => tr("Installing requirements"),
        "syncing_saves" => tr("Syncing saves"),
        "starting_game" => tr("Starting game"),
        _ => tr("Playing"),
    }
}

fn order(stage: &str) -> usize {
    STAGES
        .iter()
        .position(|s| *s == stage)
        .unwrap_or(usize::MAX)
}

fn stage_of(value: &Value) -> Option<&'static str> {
    let name = value.as_str()?;
    STAGES.iter().copied().find(|s| *s == name)
}

/// v1 hosts and receivers report only two phases.
fn phase_stage(phase: &Value) -> Option<&'static str> {
    match phase.as_str()? {
        "preparing" => Some("checking"),
        "starting" => Some("starting_game"),
        "accepted" => Some("playing"),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChoiceAction {
    pub id: String,
    pub label: String,
    /// Filled, and focused when the question opens.
    pub primary: bool,
}

impl ChoiceAction {
    /// The answer puts one side's progress in the place of the other's.
    pub fn replaces_progress(&self) -> bool {
        matches!(
            self.id.as_str(),
            "cloud-use-remote" | "cloud-use-local" | "cloud-steam"
        )
    }
}

/// Recovery choices shown in place of the stages.
#[derive(Clone, Debug, PartialEq)]
pub struct LaunchChoice {
    pub kind: String,
    pub title: String,
    pub detail: Option<String>,
    /// The side chosen last could not be backed up, so the same question came back.
    pub backup_failed: bool,
    /// The host keeps a copy of the side that is replaced, whichever answer is taken.
    pub backed_up: bool,
    pub actions: Vec<ChoiceAction>,
}

/// What the host says about the current step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    Slow,
    Repeat,
}

/// One step of the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Done,
    Current,
    Later,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LaunchState {
    /// The launched variant's game key (`<hostId>:<id>`).
    pub game: String,
    pub generation: Option<u64>,
    /// The host's launch from before this one, while this one has none of its own.
    pub before: Option<u64>,
    pub stage: &'static str,
    /// The stage on screen: it follows `stage` one step at a time (`walk`), never ahead of it.
    pub shown: &'static str,
    pub stages: Vec<&'static str>,
    pub choice: Option<LaunchChoice>,
    pub note: Option<Note>,
    /// The game plays offline (Epic).
    pub offline: bool,
    /// "Update and play": the update runs first; `progress` is 0 to 1 when known.
    pub updating: bool,
    pub progress: Option<f64>,
}

pub fn start_launch(game: &str, generation: Option<u64>) -> LaunchState {
    LaunchState {
        game: game.to_owned(),
        generation,
        before: None,
        stage: "checking",
        shown: "checking",
        stages: DEFAULT_STAGES.to_vec(),
        choice: None,
        note: None,
        offline: false,
        updating: false,
        progress: None,
    }
}

/// Applies a host update (`advance`): stage lists replace the defaults only when valid and in
/// launch order; the stage only moves forward and stays one of the shown stages.
pub fn advance(state: &LaunchState, update: &Value) -> LaunchState {
    // A receiver that is not launching still reports its last launch's stage: not this one's.
    if let Some(phase) = update["phase"].as_str()
        && !matches!(phase, "preparing" | "starting" | "accepted")
    {
        return state.clone();
    }
    let mut stages = state.stages.clone();
    if let Some(list) = update["stages"].as_array() {
        let named: Option<Vec<_>> = list.iter().map(stage_of).collect();
        if let Some(named) = named
            && !named.is_empty()
            && named.windows(2).all(|w| order(w[0]) < order(w[1]))
        {
            stages = named;
        }
    }
    // The host's stage counts; the phase only when it has none. Accepted is Playing.
    let next = match stage_of(&update["stage"]) {
        Some(stage) if update["phase"] != "accepted" => Some(stage),
        _ => phase_stage(&update["phase"]),
    };
    let mut stage = match next {
        Some(next) if order(next) > order(state.stage) => next,
        _ => state.stage,
    };
    if !stages.contains(&stage) {
        stage = stages
            .iter()
            .copied()
            .find(|s| order(s) >= order(stage))
            .or(stages.last().copied())
            .unwrap_or("playing");
    }
    let note = match update["note"].as_str() {
        Some("slow") => Some(Note::Slow),
        Some("repeat") => Some(Note::Repeat),
        _ if stage_of(&update["stage"]).is_some() || stage != state.stage => None,
        _ => state.note,
    };
    // Playing ends the bar at once: it never holds the game back.
    let shown = match stage {
        "playing" => stage,
        _ if stages.contains(&state.shown) => state.shown,
        _ => following(&stages, state.shown).unwrap_or(stage),
    };
    LaunchState {
        stage,
        shown,
        stages,
        note,
        offline: state.offline || update["offline"] == true,
        ..state.clone()
    }
}

fn following(stages: &[&'static str], shown: &str) -> Option<&'static str> {
    let after = |s: &&str| order(s) > order(shown);
    stages.iter().copied().find(after)
}

impl LaunchState {
    /// The host is further than the bar shows; a choice or an update has no bar.
    pub fn behind(&self) -> bool {
        self.shown != self.stage && self.choice.is_none() && !self.updating
    }
    /// The next step on screen, so that passed steps fill in turn.
    pub fn walk(&mut self) {
        if self.behind() {
            self.shown = following(&self.stages, self.shown).unwrap_or(self.stage);
        }
    }
    /// As the host has it, for reduced motion and for screen readers.
    pub fn caught_up(&self) -> Self {
        Self {
            shown: self.stage,
            ..self.clone()
        }
    }
}

/// The muted line under Play: the stage in plain words, or a choice's message and detail.
pub fn status_line(state: &LaunchState) -> (String, Option<String>) {
    if let Some(choice) = &state.choice {
        return (choice.title.clone(), choice.detail.clone());
    }
    if state.updating {
        return match state.progress.filter(|p| p.is_finite()) {
            Some(p) => (
                tr_with(
                    "Updating {n}%",
                    &[("n", &((p.clamp(0.0, 1.0) * 100.0).round()))],
                ),
                None,
            ),
            None => (tr("Updating").into(), None),
        };
    }
    let label = stage_label(state.shown);
    // The host's note is about its own step.
    let text = match state.note.filter(|_| !state.behind()) {
        Some(Note::Slow) => format!("{label} · {}", tr("Slow to answer")),
        Some(Note::Repeat) => again(state.stage).to_owned(),
        None => label.to_owned(),
    };
    (text, state.offline.then(|| tr("Offline").to_owned()))
}

/// The bar's segments, one per stage before Playing; none for a choice or an update.
pub fn steps(state: &LaunchState) -> Vec<(&'static str, Step)> {
    if state.choice.is_some() || state.updating {
        return Vec::new();
    }
    let at = state.stages.iter().position(|s| *s == state.shown);
    state
        .stages
        .iter()
        .copied()
        .filter(|s| *s != "playing")
        .enumerate()
        .map(|(i, s)| {
            let step = match at {
                Some(at) if i < at => Step::Done,
                Some(at) if i == at => Step::Current,
                _ => Step::Later,
            };
            (s, step)
        })
        .collect()
}

pub fn failure_choice(message: &str) -> LaunchChoice {
    let action = |id: &str, label: &str, primary| ChoiceAction {
        id: id.into(),
        label: label.into(),
        primary,
    };
    LaunchChoice {
        kind: "failed".into(),
        title: message.into(),
        detail: None,
        backup_failed: false,
        backed_up: false,
        actions: vec![
            action("retry", tr("Retry"), true),
            action("back", tr("Back"), false),
        ],
    }
}

/// The one Play button's word for a game's state, and whether the press resumes its stream.
/// `elsewhere`: another device shows the running game.
pub fn play_word(running: bool, local: bool, elsewhere: bool) -> (&'static str, bool) {
    let label = match (running, local, elsewhere) {
        (false, ..) => tr("Play"),
        (true, _, true) => tr("Play here"),
        (true, true, false) => tr("Play"),
        (true, false, false) => tr("Resume"),
    };
    (label, running && !local && !elsewhere)
}

/// A typed code: `^[a-z][a-z_-]{0,63}$`.
fn word(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    let mut chars = text.chars();
    let first = chars.next()?;
    (first.is_ascii_lowercase()
        && text.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c == '_' || c == '-'))
    .then(|| text.to_owned())
}

fn take_over_of(value: &Value) -> Option<TakeOver> {
    let text = |field: &str| {
        value[field]
            .as_str()
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let (game, device) = (text("game")?, text("device")?);
    let ids = text("gameId").zip(text("deviceId"));
    Some(TakeOver {
        game,
        device,
        game_id: ids.as_ref().map(|(g, _)| g.clone()),
        device_id: ids.map(|(_, d)| d),
        watchable: value["watchable"] == true,
    })
}

/// Who holds a running game (`TakeOverDetails`).
#[derive(Clone, Debug, PartialEq)]
pub struct TakeOver {
    pub game: String,
    pub device: String,
    pub game_id: Option<String>,
    pub device_id: Option<String>,
    pub watchable: bool,
}

/// A failure: its sentence and, when typed, its code and who holds the host.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub message: String,
    pub code: Option<String>,
    pub take_over: Option<TakeOver>,
}

impl Failure {
    /// A rejected call: the bridge's `{message, code, takeOver}` or a bare sentence.
    pub fn from_error(error: &Value) -> Self {
        let message = error
            .as_str()
            .or(error["message"].as_str())
            .unwrap_or(generic_failure());
        Self::from_fields(message, &error["code"], &error["takeOver"])
    }
    /// A reply's fields (the host status, the receiver status).
    pub fn from_fields(message: &str, code: &Value, take_over: &Value) -> Self {
        let code = word(code);
        // Codes the host sends as a bare reason, with no sentence of its own.
        let key = match code.as_deref() {
            Some("connection-test-busy") => Some("failure.connectionTestBusy"),
            Some("remote-install-off") => Some("failure.remoteInstallOff"),
            Some("remote-uninstall-off") => Some("failure.remoteUninstallOff"),
            _ => None,
        };
        Self {
            message: key.map_or_else(|| message.to_owned(), |key| t(crate::i18n::current(), key)),
            code,
            take_over: take_over_of(take_over),
        }
    }
}

/// The take-over question's words (`takeOverPrompt`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Prompt {
    pub message: String,
    pub primary: String,
    pub secondary: Option<String>,
    pub watch: Option<String>,
}

pub fn take_over_prompt(
    code: &str,
    details: &TakeOver,
    title: &str,
    local: bool,
) -> Option<Prompt> {
    let TakeOver { game, device, .. } = details;
    // Continue here talks to the local worker, which reports a changed screen with the
    // remote code; the host still offers both local choices.
    let code = if code == "game-on-other-screen" && local {
        "game-running-elsewhere"
    } else {
        code
    };
    match code {
        "game-waiting" => Some(Prompt {
            message: tr_with(
                "{game} is still running. Close it and start {title}?",
                &[("game", &game), ("title", &title)],
            ),
            primary: tr("Close and start").into(),
            ..Prompt::default()
        }),
        "game-on-other-screen" => Some(Prompt {
            message: tr_with(
                "{game} is playing on {device}. Play it here?",
                &[("game", &game), ("device", &device)],
            ),
            primary: tr("Play here").into(),
            watch: details.watchable.then(|| tr("Watch").into()),
            ..Prompt::default()
        }),
        "game-running-elsewhere" if local => Some(Prompt {
            message: tr_with(
                "{game} is running for {device}.",
                &[("game", &game), ("device", &device)],
            ),
            primary: tr("Restart here").into(),
            secondary: Some(tr("Continue here").into()),
            watch: None,
        }),
        _ => None,
    }
}

/// `takeOverSource`: the session being taken over, for the host.
pub fn take_over_source(details: Option<&TakeOver>) -> Value {
    match details.and_then(|d| d.game_id.as_ref().zip(d.device_id.as_ref())) {
        Some((game, device)) => json!({"takeOverFrom": {"game": game, "device": device}}),
        None => json!({}),
    }
}

/// An answer to the take-over question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    TakeOver,
    ContinueHere,
    Watch,
}

/// The take-over question.
#[derive(Clone, Debug, PartialEq)]
pub struct Dialog {
    pub title: String,
    pub lines: Vec<String>,
    pub choices: Vec<Choice>,
}

pub fn take_over_dialog(
    code: &str,
    details: &TakeOver,
    title: &str,
    local: bool,
    host_name: &str,
) -> Option<Dialog> {
    let prompt = take_over_prompt(code, details, title, local)?;
    let (holder, running, starts) = (&details.device, &details.game, title);
    // Beside "Continue here" the other answer restarts the game, whatever the code says.
    let destructive = code != "game-on-other-screen" || prompt.secondary.is_some();
    let take = choice("take-over", &prompt.primary);
    let (danger, action) = if destructive {
        let action = prompt.secondary.as_deref();
        (
            Some(take),
            action.map(|label| choice("continue-here", label)),
        )
    } else {
        (None, Some(take))
    };
    let mut choices = answers(choice("not-now", tr("Cancel")), danger, action);
    if let Some(label) = &prompt.watch {
        choices.insert(1, choice("watch", label));
    }
    let title = match code {
        "game-waiting" => tr_with("{running} is still running", &[("running", &running)]),
        "game-on-other-screen" => tr_with(
            "{running} is playing on {holder}",
            &[("running", &running), ("holder", &holder)],
        ),
        _ => tr_with(
            "{running} is running for {holder}",
            &[("running", &running), ("holder", &holder)],
        ),
    };
    let from = if code == "game-waiting" {
        tr_with("Nobody is watching it · {host}", &[("host", &host_name)])
    } else {
        tr_with("Moves from {holder} to here", &[("holder", &holder)])
    };
    // What the red answer costs is said before it can be chosen.
    let cost = destructive.then(|| {
        if prompt.secondary.is_some() {
            tr("Restart here starts again from the last save. Progress since then is lost.").into()
        } else {
            tr_with(
                "{running} closes and {title} starts. Unsaved progress in {running} may be lost.",
                &[("running", &running), ("title", &starts)],
            )
        }
    });
    Some(Dialog {
        title,
        lines: [Some(from), cost].into_iter().flatten().collect(),
        choices,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const STANDALONE: [&str; 5] = [
        "checking",
        "starting_steam",
        "syncing_saves",
        "starting_game",
        "playing",
    ];

    #[test]
    fn a_launch_starts_at_checking_with_the_stages_every_launch_has() {
        let state = start_launch("local:g", Some(4));
        assert_eq!(state.stage, "checking");
        assert_eq!(state.stages, DEFAULT_STAGES);
        assert_eq!(state.generation, Some(4));
    }

    #[test]
    fn the_hosts_stage_list_shows_only_the_stages_this_launch_goes_through() {
        let state = advance(&start_launch("g", None), &json!({"stages": STANDALONE}));
        assert_eq!(state.stages, STANDALONE);
        let state = advance(&state, &json!({"stages": ["playing", "checking"]}));
        assert_eq!(state.stages, STANDALONE);
        let state = advance(&state, &json!({"stages": ["checking", "bogus"]}));
        assert_eq!(state.stages, STANDALONE);
    }

    #[test]
    fn stages_never_move_backwards_and_an_unshown_stage_lands_on_the_next_shown() {
        let state = advance(
            &start_launch("g", None),
            &json!({"stages": STANDALONE, "stage": "syncing_saves"}),
        );
        assert_eq!(state.stage, "syncing_saves");
        let state = advance(&state, &json!({"stage": "starting_steam"}));
        assert_eq!(state.stage, "syncing_saves");
        let state = advance(&state, &json!({"stage": "playing"}));
        assert_eq!(state.stage, "playing");
        assert_eq!(advance(&state, &json!({"stage": "checking"})), state);
        let state = advance(&start_launch("g", None), &json!({"stage": "syncing_saves"}));
        assert_eq!(state.stage, "starting_game");
    }

    #[test]
    fn v1_phases_fall_back_and_a_receiver_that_is_not_launching_changes_nothing() {
        let state = advance(&start_launch("g", None), &json!({"phase": "preparing"}));
        assert_eq!(state.stage, "checking");
        let state = advance(&state, &json!({"phase": "starting"}));
        assert_eq!(state.stage, "starting_game");
        let state = advance(&state, &json!({"phase": "accepted"}));
        assert_eq!(state.stage, "playing");
        let fresh = start_launch("g", None);
        for stale in [
            json!({"phase": "failed", "stage": "signing_in", "note": "slow"}),
            json!({"phase": "stopped", "stage": "starting_game"}),
            json!({"phase": "idle"}),
        ] {
            assert_eq!(advance(&fresh, &stale), fresh);
        }
        // A v2 receiver: the host's stage wins over `starting`; accepted is Playing.
        let stages = json!(["checking", "signing_in", "starting_game", "playing"]);
        let state = advance(
            &fresh,
            &json!({"phase": "starting", "stage": "signing_in", "stages": stages}),
        );
        assert_eq!(state.stage, "signing_in");
        let state = advance(
            &state,
            &json!({"phase": "accepted", "stage": "starting_game"}),
        );
        assert_eq!(state.stage, "playing");
    }

    #[test]
    fn a_note_names_a_slow_or_repeated_step_and_leaves_with_the_step() {
        let stages = json!(["checking", "signing_in", "starting_game", "playing"]);
        let state = advance(
            &start_launch("g", None),
            &json!({"stage": "signing_in", "stages": stages, "note": "repeat"}),
        );
        assert_eq!(
            status_line(&state.caught_up()),
            ("Signing in again".into(), None)
        );
        let state = advance(&state, &json!({"stage": "signing_in", "note": "slow"}));
        assert_eq!(
            status_line(&state.caught_up()),
            ("Signing in \u{b7} Slow to answer".into(), None)
        );
        assert_eq!(advance(&state, &json!({"phase": "preparing"})), state);
        assert_eq!(
            advance(&state, &json!({"stage": "signing_in", "note": "bogus"})).note,
            None
        );
        assert_eq!(advance(&state, &json!({"phase": "starting"})).note, None);
    }

    #[test]
    fn offline_updates_and_choices_shape_the_status_line() {
        let state = advance(&start_launch("g", None), &json!({"offline": true}));
        let state = advance(&state, &json!({"stage": "playing", "offline": false}));
        assert!(state.offline);
        assert_eq!(
            status_line(&state),
            ("Playing".into(), Some("Offline".into()))
        );
        let mut updating = start_launch("g", None);
        updating.updating = true;
        assert_eq!(status_line(&updating).0, "Updating");
        updating.progress = Some(0.426);
        assert_eq!(status_line(&updating).0, "Updating 43%");
        assert!(steps(&updating).is_empty(), "no bar while updating");
        let mut failed = start_launch("g", None);
        failed.choice = Some(failure_choice("Game exited"));
        assert_eq!(status_line(&failed), ("Game exited".into(), None));
        assert!(steps(&failed).is_empty());
    }

    #[test]
    fn passed_steps_show_one_at_a_time_and_an_end_shows_at_once() {
        let start = start_launch("g", None);
        let mut state = advance(
            &start,
            &json!({"stages": STANDALONE, "stage": "syncing_saves", "note": "slow"}),
        );
        assert_eq!(
            status_line(&state).0,
            "Checking",
            "without the later step's note"
        );
        let mut seen = vec![state.shown];
        while state.behind() {
            state.walk();
            seen.push(state.shown);
        }
        assert_eq!(seen, ["checking", "starting_steam", "syncing_saves"]);
        assert_eq!(status_line(&state).0, "Syncing saves \u{b7} Slow to answer");
        state.walk();
        assert_eq!(state.shown, "syncing_saves", "never ahead of the host");
        // Playing, a failure and reduced motion do not wait for the steps between.
        let late = advance(&start, &json!({"stages": STANDALONE, "stage": "playing"}));
        assert_eq!(late.shown, "playing");
        let mut failed = advance(&start, &json!({"stage": "starting_game"}));
        assert_eq!(failed.caught_up().shown, "starting_game");
        failed.choice = Some(failure_choice("Game exited"));
        assert!(!failed.behind());
        // A list that leaves the shown step out goes on with the next one it has.
        let mut state = start_launch("g", None);
        state.shown = "starting_steam";
        state.stage = "starting_steam";
        assert_eq!(
            advance(&state, &json!({"stage": "starting_game"})).shown,
            "starting_game"
        );
    }

    #[test]
    fn the_bar_has_a_segment_per_stage_before_playing() {
        let state =
            advance(&start_launch("g", None), &json!({"stage": "starting_game"})).caught_up();
        assert_eq!(
            steps(&state),
            [("checking", Step::Done), ("starting_game", Step::Current)]
        );
        assert_eq!(
            stage_label("installing_requirements"),
            "Installing requirements"
        );
    }

    #[test]
    fn a_failure_offers_retry_first_and_back() {
        let choice = failure_choice("Game exited");
        assert_eq!(
            choice.actions[0],
            ChoiceAction {
                id: "retry".into(),
                label: "Retry".into(),
                primary: true,
            }
        );
        let ids: Vec<_> = choice.actions.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["retry", "back"]);
    }

    #[test]
    fn the_button_word_follows_who_shows_the_running_game() {
        assert_eq!(play_word(false, true, false), ("Play", false));
        assert_eq!(play_word(true, true, false), ("Play", false));
        assert_eq!(play_word(true, false, false), ("Resume", true));
        assert_eq!(play_word(true, false, true), ("Play here", false));
        assert_eq!(play_word(true, true, true), ("Play here", false));
    }

    #[test]
    fn failures_keep_their_code_and_who_holds_the_game() {
        let failure = Failure::from_error(&json!({
            "message": "Busy", "code": "game-running-elsewhere",
            "takeOver": {"game": "Hades", "device": "TV", "gameId": "h", "deviceId": "tv"},
        }));
        assert_eq!(failure.code.as_deref(), Some("game-running-elsewhere"));
        let holder = failure.take_over.clone().expect("details");
        assert_eq!(
            (holder.game.as_str(), holder.device.as_str()),
            ("Hades", "TV")
        );
        assert_eq!(
            take_over_source(Some(&holder)),
            json!({"takeOverFrom": {"game": "h", "device": "tv"}})
        );
        assert_eq!(Failure::from_error(&json!("plain")).message, "plain");
        assert_eq!(Failure::from_error(&json!(null)).message, generic_failure());
        assert_eq!(
            Failure::from_error(&json!({"message": "x", "code": "Not A Word"})).code,
            None
        );
        assert_eq!(
            Failure::from_fields("", &json!("connection-test-busy"), &Value::Null).message,
            "The host is testing a connection. Try again soon."
        );
        // Details without the ids do not name a session to take over.
        let bare =
            Failure::from_error(&json!({"message": "x", "takeOver": {"game": "A", "device": "B"}}));
        assert_eq!(take_over_source(bare.take_over.as_ref()), json!({}));
    }

    #[test]
    fn remote_install_and_uninstall_refusals_are_worded_from_the_code() {
        for (code, words) in [
            ("remote-install-off", "Installing from other devices is off"),
            ("remote-uninstall-off", "Removing from other devices is off"),
        ] {
            let failure = Failure::from_error(&json!({"message": "raw text", "code": code}));
            assert!(failure.message.starts_with(words), "{}", failure.message);
        }
    }

    #[test]
    fn the_take_over_prompt_matches_the_web_words() {
        let holder = TakeOver {
            game: "Hades".into(),
            device: "TV".into(),
            game_id: None,
            device_id: None,
            watchable: true,
        };
        let waiting = take_over_prompt("game-waiting", &holder, "Celeste", true).unwrap();
        assert_eq!(
            waiting.message,
            "Hades is still running. Close it and start Celeste?"
        );
        assert_eq!(waiting.primary, "Close and start");
        let other = take_over_prompt("game-on-other-screen", &holder, "Hades", false).unwrap();
        assert_eq!(
            (other.primary.as_str(), other.watch.as_deref()),
            ("Play here", Some("Watch"))
        );
        // Continue here on this host reports the remote code; both local choices stay.
        let here = take_over_prompt("game-on-other-screen", &holder, "Hades", true).unwrap();
        assert_eq!(here.secondary.as_deref(), Some("Continue here"));
        assert_eq!(
            take_over_prompt("game-running-elsewhere", &holder, "Hades", false),
            None
        );
        assert_eq!(take_over_prompt("host-busy", &holder, "Hades", true), None);

        let dialog = take_over_dialog(
            "game-running-elsewhere",
            &holder,
            "Hades",
            true,
            "This host",
        )
        .unwrap();
        assert_eq!(dialog.title, "Hades is running for TV");
        let cost = "Restart here starts again from the last save. Progress since then is lost.";
        assert_eq!(dialog.lines, ["Moves from TV to here", cost]);
        let see = |dialog: &Dialog| -> Vec<_> {
            let choices = dialog.choices.iter();
            choices.map(|c| (c.key, c.danger, c.initial)).collect()
        };
        let continues = ("continue-here", false, true);
        let restarts = ("take-over", true, false);
        let cancel = |filled| ("not-now", false, filled);
        assert_eq!(see(&dialog), [cancel(false), restarts, continues]);
        let waiting = take_over_dialog("game-waiting", &holder, "Celeste", true, "Den").unwrap();
        assert_eq!(waiting.title, "Hades is still running");
        let cost = "Hades closes and Celeste starts. Unsaved progress in Hades may be lost.";
        assert_eq!(waiting.lines, ["Nobody is watching it \u{b7} Den", cost]);
        assert_eq!(see(&waiting), [cancel(true), restarts]);
        let watch =
            take_over_dialog("game-on-other-screen", &holder, "Hades", false, "Den").unwrap();
        let plays = ("take-over", false, true);
        assert_eq!(see(&watch), [cancel(false), ("watch", false, false), plays]);
        assert_eq!(watch.lines.len(), 1, "nothing is lost");
        // On this host it can be continued or restarted: one answer is the first, and the restart
        // loses progress.
        let here = take_over_dialog("game-on-other-screen", &holder, "Hades", true, "Den").unwrap();
        assert_eq!(see(&here), [cancel(false), restarts, continues]);
    }
}
