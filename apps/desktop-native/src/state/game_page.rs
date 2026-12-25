//! The game page's view model: `state/gamePage.ts`, the launch half of `store.svelte.ts`
//! (`prepareLaunch`, `launch`, `cancelLaunch`, `chooseLaunch`, `answerTakeOver`, the status
//! polls of `appLifecycle.svelte.ts` `watchLaunch`), `state/installs.ts` (Download) and
//! `state/playRecord.ts`. Every call is a [`Request`] with the web app's op name; the view
//! runs it and hands the reply back to [`GamePage::reply`]. No iced types.
mod inputs;
mod move_installation;
pub mod recovery;
pub mod setup;
mod status;
use crate::i18n::{tr, tr_with};
use crate::state::downloads::{self, Job};
use crate::state::launch::{self, Answer, Failure, LaunchState, TakeOver};
use crate::state::play_record;
use crate::state::titles::Game;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub use inputs::{inputs_to_choose, kept, missing_input, read_page, setup_action};

/// What a reply is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    ExtensionLaunch,
    SteamPlayingAccount(String),
    EpicUpdateSize(String),
    Source(String),

    Roster(String),
    Stores,
    /// `launch.check` of this game id.
    Check(String),
    /// `receiver.start` or `receiver.continue_here` of this game key.
    Launched(String),
    HostStatus,
    ReceiverStatus(u64),
    Cancelled,
    /// The play record of this game key.
    Record(String),
    /// One screenshot picture: game key and shot id.
    Shot(String, String),
    /// A status or rating change of this game key.
    Changed(String),
    Screenshot(String),
    /// A store job was queued: the game's title and the job.
    Queued(String, String),
    /// The recent list was saved; the library keeps it.
    Recent(Vec<String>),
    LocalGames,
    Shortcut,
    Policy(String),
    MoveInstallation(String),
    /// The picker answered with a folder for the saves of this game key.
    SavesPicked(String),
    /// `game.saves.check` of this game key, in this folder.
    SavesChecked(String, String),
    /// The picker answered for this game id's input.
    InputPicked(String, String),
    /// `game.input.set` of this game id.
    InputSet(String),
    /// `game.build` of this game id.
    SetupAsked(String),
    RuntimeSetup,
    Suggestion(String),
    InstallTool(String),
    ToolStatus(String, String),
    InstalledTools(String, String),
    KeepRuntime(String, String),
    Ignore,
}

/// One bridge call.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub then: Then,
    pub op: &'static str,
    pub payload: Value,
}

fn request(then: Then, op: &'static str, payload: Value) -> Request {
    Request { then, op, payload }
}

/// A game's play record as the page shows it.
#[derive(Clone, Debug, Default)]
pub struct RecordView {
    pub record: Option<Value>,
    /// The read failed: the page leaves the rows out.
    pub failed: bool,
    /// Screenshot pictures by id, as data URLs.
    pub shots: HashMap<String, String>,
}

/// A question the page asks over itself.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// The host refused the launch: another game or device holds it.
    TakeOver { code: String, details: TakeOver },
}

/// The installation actions a game offers (`installationCapabilities`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    pub download: bool,
    pub update: bool,
    pub verify: bool,
    pub repair: bool,
    pub move_to: bool,
    pub uninstall: bool,
}

/// What the host says of an extension game beyond installed or not (protocol 3, `variants.ts`
/// `gameStateWord`): the input it waits for, a build it needs, or a newer version.
pub fn state_word(game: &Game) -> Option<String> {
    let raw = &game.raw;
    match (raw["install_state"].as_str(), raw["needs"].as_str()) {
        (Some("needs_input"), Some(label)) if !label.is_empty() => {
            Some(tr_with("Needs {what}", &[("what", &label)]))
        }
        (Some("not_built"), _) => Some(tr("Setup needed").into()),
        _ => raw["update_available"]
            .as_str()
            .filter(|v| !v.is_empty())
            .map(|_| tr("Update available").into()),
    }
}

/// How a status looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Good,
    Warning,
    Muted,
}

/// What an installed game that cannot start is waiting for, in words.
fn readiness(game: &Game) -> Option<String> {
    let words = match game.text("readiness_reason")? {
        "local-executable-missing" => tr("Game file missing"),
        "local-installer-pending" => tr("Installer not finished"),
        "local-environment-required" => tr("Windows setup needed"),
        "extension-unavailable" => tr("Emulator unavailable"),
        "installation-incomplete" => tr("Installation incomplete"),
        "owned-launch-recipe-required" | "invalid-owned-launch-recipe" => {
            tr("Launch details missing")
        }
        "client-required" => {
            let name = match game.source_name() {
                "Steam" => tr("Steam app"),
                name => name,
            };
            return Some(tr_with("{name} missing", &[("name", &name)]));
        }
        _ => return None,
    };
    Some(words.into())
}

/// One button of the hero row, in order (`HeroActions.svelte`).
#[derive(Clone, Debug, PartialEq)]
pub enum Hero {
    /// Play, Resume or Play here; `loading` while the launch runs.
    Play {
        label: &'static str,
        enabled: bool,
        loading: bool,
    },
    /// Cancel a running launch.
    Cancel,
    /// A launch choice in place of Play: id, label, primary.
    Choice(String, String, bool),
    Download {
        enabled: bool,
    },
    /// In place of Download on another device's copy: the input the game waits for ("Needs
    /// your game dump"). Only its own host chooses it.
    Needs(String),
    /// Choose the input this host's own copy waits for.
    Choose,
    /// Set up this host's own copy: `game.build`'s action, `build` or `rebuild`.
    Setup(&'static str),
    /// The page with the option a setup was refused for.
    SetupOptions,
    /// A listed download's Pause, Resume or Retry (the Downloads row's `job:{key}:{action}`),
    /// primary in place of Download on a game that is not installed.
    Job {
        key: String,
        action: &'static str,
        primary: bool,
    },
    /// Cancel the listed download (`job:{key}:cancel`).
    JobCancel(String),
    Variants(usize),
    CloseGame {
        enabled: bool,
    },
    More,
    Favorite,
}

impl Hero {
    /// It takes a press.
    pub fn works(&self) -> bool {
        !matches!(
            self,
            Hero::Needs(_) | Hero::Download { enabled: false } | Hero::Play { enabled: false, .. }
        )
    }

    /// It takes the game a step on: what a page opens on. The rest is always there.
    pub fn is_main(&self) -> bool {
        !matches!(self, Hero::Variants(_) | Hero::More | Hero::Favorite)
    }

    /// The button's focus key.
    pub fn key(&self) -> String {
        match self {
            Hero::Play { .. } => "game:play".into(),
            Hero::Cancel => "game:cancel".into(),
            Hero::Choice(id, ..) => format!("game:choice:{id}"),
            Hero::Download { .. } => "game:download".into(),
            Hero::Needs(_) => "game:needs".into(),
            Hero::Choose => "game:choose".into(),
            Hero::Setup(_) => "game:setup".into(),
            Hero::SetupOptions => "game:setup-options".into(),
            Hero::Job { key, .. } | Hero::JobCancel(key) => key.clone(),
            Hero::Variants(_) => "game:variants".into(),
            Hero::CloseGame { .. } => "game:close".into(),
            Hero::More => "game:more".into(),
            Hero::Favorite => "game:favorite".into(),
        }
    }
}

/// The launch being followed, for Retry and the take-over answers.
#[derive(Clone, Debug)]
struct Last {
    game: Game,
    /// Launched on this host (not through the receiver).
    local: bool,
    options: Value,
    recent: Vec<String>,
    accepted: bool,
    display: Option<Display>,
    /// The start answered the take-over question (asked or not).
    answered: bool,
}

/// A launch refused for a missing tool. The host may ask about it, so its question is looked
/// for before the refusal shows.
#[derive(Clone, Debug)]
struct Held {
    failure: Failure,
    facts: Value,
    sought: bool,
}

pub type Display = ([i32; 2], [u32; 2]);

#[derive(Debug)]
pub struct Picker {
    pub key: String,
    pub label: String,
    pub current: Value,
    pub options: Vec<(Value, String)>,
}
impl Picker {
    pub fn selected(&self) -> Option<usize> {
        self.options.iter().position(|(v, _)| *v == self.current)
    }
}
#[derive(Default)]
pub struct GamePage {
    /// Where the hero's buttons stand, line by line, as they were last laid out.
    pub button_places: crate::ui::motion::Places,
    pub status_anchor: crate::ui::choice::Anchor,
    pub rating_anchor: crate::ui::choice::Anchor,
    pub icons: crate::views::game::icons::Icons,
    pub previous_shelf: Option<bool>,
    pub source: Value,
    pub page_error: Option<String>,
    pub runtime_setup: Option<(String, bool)>,
    pub download_prompt: Option<(String, String)>,
    requested_copy: Option<(String, String, String)>,
    /// The game key whose folder of saves is being picked or read.
    pub bringing: Option<String>,
    moving_installation: Option<String>,
    /// An input's picker, its check or a request to set up is out.
    pub choosing: bool,
    /// By game key, until the owner tries again or leaves that game's page.
    pub refused: HashMap<String, inputs::Refused>,
    /// The failed setups an input was chosen again for since: no longer shown.
    pub settled_jobs: HashSet<String>,
    /// The open game while its setup runs.
    pub building: Option<String>,
    pub uninstall_error: HashMap<String, String>,
    /// The games being uninstalled now, by key: nothing else is offered for them.
    pub uninstalling: HashSet<String>,

    pub variant_menu: Option<String>,
    pub variant_return: Option<String>,
    pub variant_order: Vec<String>,
    pub roster: HashMap<String, Value>,
    pub seating: bool,
    pub slide: crate::ui::motion::Tween,
    pub sliding: bool,
    pub variants_motion: crate::views::game::VariantMotion,
    pub leaving_panel: Option<Box<crate::state::game_panel::Panel>>,
    /// Writes of lines typed just before their panel closed, not sent yet.
    pub typed: Vec<crate::state::game_panel::fields::Call>,
    pub record_now: Option<f64>,
    pub picker: Option<Picker>,
    pub recovery: recovery::Recovery,
    pub trial: Option<recovery::Trial>,
    pub launch_host: Option<String>,
    pub setup: setup::Setup,
    pub local_games: HashMap<String, Value>,
    pub launch: Option<LaunchState>,
    pub busy: bool,
    pub ask: Option<Ask>,
    pub records: HashMap<String, RecordView>,
    /// `store.list`'s entries, read once when a page first opens.
    pub stores: Vec<Value>,
    pub stores_loaded: bool,
    /// The early launch check's stages by game id.
    pub checks: HashMap<String, Vec<&'static str>>,
    /// The title bar's line after an action: words and whether it warns.
    pub notice: Option<(String, bool)>,
    pub variants_open: bool,
    last: Option<Last>,
    held: Option<Held>,
    last_steam_playing_account: Option<String>,
    last_local_failure: String,
    receiver_attempt: u64,
    last_receiver_error: String,
    last_end: String,
}

/// A game's id within its store (`storeGameId`).
pub fn store_game_id(game: &Game) -> Option<String> {
    let scalar = |v: &Value| match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    ["source_id", "app_id", "app_name"]
        .iter()
        .find_map(|field| scalar(&game.raw[*field]))
        .or_else(|| {
            let prefix = format!("{}:", game.source);
            Some(game.id.strip_prefix(&prefix).unwrap_or(&game.id).to_owned())
                .filter(|id| !id.is_empty())
        })
}

pub(crate) fn supports(store: &Value, capability: &str) -> bool {
    store["capabilities"]["supported"]
        .as_array()
        .is_some_and(|list| list.iter().any(|c| c == capability))
}

/// The game key's host (`<hostId>:<id>`).
fn host_of(key: &str) -> &str {
    key.split_once(':').map_or(key, |(host, _)| host)
}

/// The cause's sentence of a failed call.
fn sentence(error: &Value) -> String {
    Failure::from_error(error).message
}

impl GamePage {
    /// The store entry whose games carry the game's source (`storeOf`).
    pub fn store_of(&self, game: &Game) -> Option<&Value> {
        let source = game.source.to_lowercase();
        let explicit = game.text("store").and_then(|id| {
            self.stores
                .iter()
                .find(|entry| entry["identity"]["id"] == id)
        });
        explicit.or_else(|| {
            self.stores.iter().find(|entry| {
                entry["source"]
                    .as_str()
                    .is_some_and(|s| s.to_lowercase() == source)
            })
        })
    }

    /// The game can be started, or set up and started.
    pub fn playable(&self, game: &Game) -> bool {
        game.online
            && !self.uninstalling.contains(&game.key())
            && (game.raw["launch_ready"] != false || self.setup.runnable(game))
    }

    /// The game's one status: what it is doing, else what it needs. None while a launch runs,
    /// which tells its own steps.
    pub fn status(&self, game: &Game) -> Option<(String, &'static str, Tone)> {
        let launch = self.launch.as_ref().filter(|l| l.game == game.key());
        let waiting = |words: String| (words, "circle-alert", Tone::Warning);
        Some(if !game.online {
            (tr("Host offline").into(), "wifi-off", Tone::Muted)
        } else if self.uninstalling.contains(&game.key()) {
            (tr("Uninstalling").into(), "trash-2", Tone::Muted)
        } else if !game.installed() {
            let words = state_word(game).unwrap_or_else(|| tr("Not installed").into());
            (words, "download", Tone::Muted)
        } else if launch.is_some_and(|l| l.choice.is_none()) {
            return None;
        } else if self.setup.runnable(game) {
            waiting(tr("Setup needed").into())
        } else if game.running() {
            let roster = self.roster.get(&game.key());
            let screen = roster.and_then(|r| Some((r["screen"].as_str()?, &r["screen_yours"])));
            let words = match (super::now_playing::on(game), screen) {
                (Some((_, true)), _) => tr("Playing here").to_owned(),
                (Some((device, false)), _) => {
                    tr_with("Playing on {device}", &[("device", &device)])
                }
                (None, Some((_, yours))) if *yours == true => tr("Playing here").to_owned(),
                (None, Some((device, _))) => tr_with("Playing on {device}", &[("device", &device)]),
                (None, None) if roster.is_some() => tr("Running, nobody watching").into(),
                (None, None) => tr("Running").into(),
            };
            (words, "play", Tone::Good)
        } else if game.raw["launch_ready"] == false {
            waiting(readiness(game).unwrap_or_else(|| tr("Setup needed").into()))
        } else {
            (tr("Ready to play").into(), "circle-check", Tone::Good)
        })
    }

    pub fn caps(&self, game: &Game) -> Caps {
        if self.uninstalling.contains(&game.key()) {
            // Its row stays, with the progress in it.
            return Caps {
                uninstall: game.installed(),
                ..Default::default()
            };
        }
        if game.host_id != "local" {
            let allows = |kind: &str| {
                game.online
                    && game.raw["store"].as_str().is_some_and(|s| !s.is_empty())
                    && game.raw["install_capabilities"]
                        .as_array()
                        .is_some_and(|kinds| kinds.iter().any(|v| v == kind))
            };
            return Caps {
                download: !game.installed() && allows("install"),
                uninstall: game.installed() && allows("uninstall"),
                ..Default::default()
            };
        }
        let Some(store) = self.store_of(game) else {
            return Caps::default();
        };
        let local = game.host_id == "local";
        let installed = game.installed();
        let declared = game.raw["install_capabilities"].as_array();
        let allows = |kind: &str| declared.is_none_or(|list| list.iter().any(|k| k == kind));
        // Repair and Move only where the store declares them (`installationCapabilities`).
        let declares = |kind| local && installed && allows(kind) && supports(store, kind);
        Caps {
            download: local && !installed && allows("install"),
            update: local && installed && allows("update"),
            verify: local && installed && allows("verify"),
            repair: declares("repair") && supports(store, "verify"),
            move_to: declares("move"),
            uninstall: local && installed && allows("uninstall"),
        }
    }

    fn launching(&self) -> bool {
        self.launch
            .as_ref()
            .is_some_and(|l| l.choice.is_none() && l.stage != "playing")
    }

    fn notify(&mut self, words: impl Into<String>, warning: bool) {
        self.notice = Some((words.into(), warning));
    }

    /// A launch failure: a take-over question, else a choice on the strip, else the line.
    fn launch_failed(&mut self, failure: Failure, title: &str, local: bool) {
        if let (Some(code), Some(details)) = (&failure.code, &failure.take_over)
            && launch::take_over_prompt(code, details, title, local).is_some()
        {
            self.launch = None;
            self.ask = Some(Ask::TakeOver {
                code: code.clone(),
                details: details.clone(),
            });
            return;
        }
        match &mut self.launch {
            Some(launch) if launch.choice.is_none() => {
                launch.choice = Some(launch::failure_choice(&failure.message));
            }
            _ => self.notify(failure.message, true),
        }
    }

    /// Play here on the game another device plays asks nothing: an older host
    /// that still refuses the plain start gets it once more, taking the game over, or
    /// continuing it here when it runs on this host for a device. Another game still asks.
    pub(super) fn play_here_again(&mut self) -> Vec<Request> {
        let (Some(Ask::TakeOver { code, details }), Some(last)) = (&self.ask, &self.last) else {
            return Vec::new();
        };
        if last.answered || details.game_id.as_deref() != Some(last.game.id.as_str()) {
            return Vec::new();
        }
        let local = last.game.host_id == "local";
        let Some(prompt) = launch::take_over_prompt(code, details, &last.game.title, local) else {
            return Vec::new();
        };
        let answer = if prompt.secondary.is_some() {
            Answer::ContinueHere
        } else {
            Answer::TakeOver
        };
        let display = last.display;
        self.again(Some(answer), display)
    }

    /// Queues a store job for a game on this host.
    fn job(&mut self, game: &Game, wanted: &str) -> Vec<Request> {
        if self.uninstalling.contains(&game.key()) {
            return vec![];
        }
        if game.host_id != "local" {
            let caps = self.caps(game);
            let op = match wanted {
                "install" if caps.download => "store.install",
                "uninstall" if caps.uninstall => "store.uninstall",
                _ => return vec![],
            };
            let Some(id) = store_game_id(game) else {
                return vec![];
            };
            return vec![request(
                Then::Queued(game.title.clone(), wanted.into()),
                op,
                json!({"store":game.raw["store"],"game":id,"hostId":game.host_id}),
            )];
        }
        let Some(store) = self.store_of(game) else {
            self.notify(tr("This game does not support managed downloads."), true);
            return Vec::new();
        };
        let capability = if wanted == "install" {
            "download"
        } else {
            wanted
        };
        let job = if supports(store, capability) {
            wanted
        } else if wanted == "verify" && supports(store, "repair") {
            "repair"
        } else {
            let name = store["identity"]["name"]
                .as_str()
                .unwrap_or(tr("This store"));
            self.notify(
                tr_with("{store} cannot do that.", &[("store", &name)]),
                true,
            );
            return Vec::new();
        };
        let Some(id) = store_game_id(game) else {
            self.notify(tr("Refresh the library, then try again."), true);
            return Vec::new();
        };
        let store_id = store["identity"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let op = match job {
            "install" => "store.install",
            "update" => "store.update",
            "verify" => "store.verify",
            "uninstall" => "store.uninstall",
            _ => "store.repair",
        };
        vec![request(
            Then::Queued(game.title.clone(), job.to_owned()),
            op,
            json!({"store": store_id, "game": id}),
        )]
    }

    /// The reads a page makes when it opens (stores once, the launch check, the record).
    pub fn open(&mut self, game: &Game) -> Vec<Request> {
        let mut requests = Vec::new();
        if !self.stores_loaded {
            requests.push(request(Then::Stores, "store.list", json!({})));
        }
        if game.host_id == "local" && game.installed() {
            requests.push(request(
                Then::Check(game.id.clone()),
                "launch.check",
                json!({"hostId": "local", "gameId": game.id}),
            ));
        }
        if game.host_id == "local" && game.source.eq_ignore_ascii_case("local") {
            requests.push(request(Then::LocalGames, "local.list", json!({})))
        }
        requests.push(self.read_record(game));
        requests
    }

    fn read_record(&self, game: &Game) -> Request {
        request(
            Then::Record(game.key()),
            "feature",
            play_record::ask(&game.host_id, &format!("/{}", game.id), "GET", None),
        )
    }

    /// The page leaves: its early check is discarded.
    pub fn leave(&mut self, game: &Game) -> Vec<Request> {
        self.picker = None;
        self.refused.remove(&game.key());
        self.variant_menu = None;
        self.variants_open = false;
        self.setup.cancel();
        self.setup.steps.clear();
        self.setup.id.clear();
        self.setup.error = None;
        if game.host_id != "local" || self.checks.remove(&game.id).is_none() {
            return Vec::new();
        }
        vec![request(
            Then::Ignore,
            "launch.check.discard",
            json!({"hostId": "local", "gameId": game.id}),
        )]
    }

    /// Another device shows the running game: the group's snapshot says so once it lists the
    /// game, else the roster's screen.
    pub fn elsewhere(&self, game: &Game) -> bool {
        if let Some((_, yours)) = super::now_playing::on(game) {
            return !yours;
        }
        self.roster.get(&game.key()).is_some_and(|r| {
            r["screen"].as_str().is_some_and(|s| !s.is_empty()) && r["screen_yours"] != true
        })
    }

    /// The hero row for the shown game; `variants` is its title's variant count.
    pub fn hero(&self, game: &Game, variants: usize) -> Vec<Hero> {
        self.hero_for(game, variants, None)
    }

    /// The hero actions with the game's download job (`listedJob`): its toggle follows Play on
    /// an installed game (an update), and replaces Download, with Cancel, on one that is not.
    pub fn hero_for(&self, game: &Game, variants: usize, job: Option<&Job>) -> Vec<Hero> {
        let launch = self.launch.as_ref().filter(|l| l.game == game.key());
        // A failed setup offers Setup again, never the job's Retry.
        let listed = job.filter(|j| {
            self.shows_job(game, j)
                && !(game.host_id == "local" && downloads::is_setup(j) && j.finished())
        });
        let toggle = |j: &Job, primary| {
            downloads::job_actions(j).toggle.map(|action| Hero::Job {
                key: format!("job:{}:{action}", j.key()),
                action,
                primary,
            })
        };
        let mut hero = Vec::new();
        let setting_up = self.setup.active() && self.setup.id == game.id;
        // A stale game is built again before Play, which stays beside it.
        if game.installed()
            && !game.running()
            && launch.is_none()
            && !setting_up
            && listed.is_none()
            && !self.uninstalling.contains(&game.key())
        {
            hero.extend(self.setup_row(game, job));
        }
        if setting_up {
            hero.push(Hero::Cancel)
        } else if !game.installed()
            && let Some(j) = listed
        {
            hero.extend(toggle(j, true));
            if downloads::job_actions(j).cancel {
                hero.push(Hero::JobCancel(format!("job:{}:cancel", j.key())));
            }
        } else if game.installed()
            // A game running on this host's own screen offers Close game, not Play; one played
            // on another device offers Play, which brings it back here.
            && !(game.host_id == "local"
                && game.running()
                && launch.is_none()
                && !self.elsewhere(game))
        {
            match launch.and_then(|l| l.choice.as_ref()) {
                Some(choice) => hero.extend(
                    choice
                        .actions
                        .iter()
                        .map(|a| Hero::Choice(a.id.clone(), a.label.clone(), a.primary)),
                ),
                None => {
                    let (label, _) = launch::play_word(
                        game.running(),
                        game.host_id == "local",
                        self.elsewhere(game),
                    );
                    let loading = launch.is_some_and(|l| l.stage != "playing");
                    hero.push(Hero::Play {
                        label: self.setup.label(game, label),
                        enabled: launch.is_none() && self.playable(game) && !self.busy,
                        loading,
                    });
                    if loading {
                        hero.push(Hero::Cancel);
                    }
                }
            }
        } else if !game.installed() && missing_input(game).is_some() {
            hero.push(Hero::Choose);
        } else if !game.installed() && game.raw["install_state"] == "needs_input" {
            hero.push(Hero::Needs(state_word(game).unwrap_or_default()));
        } else if !game.installed() && setup_action(game).is_some() {
            hero.extend(self.setup_row(game, job));
        } else if !game.installed() {
            hero.push(Hero::Download {
                enabled: game.online && self.caps(game).download && !self.busy,
            });
        }
        if game.installed()
            && !setting_up
            && let Some(j) = listed
        {
            hero.extend(toggle(j, false));
            if downloads::is_setup(j) {
                hero.push(Hero::JobCancel(format!("job:{}:cancel", j.key())));
            }
        }
        if variants > 1 || self.variants_open {
            hero.push(Hero::Variants(variants));
        }
        // Cancel belongs to a start, Close game to a running game: never both.
        let starting = launch.is_some_and(|l| l.stage != "playing");
        if game.running() && !starting {
            hero.push(Hero::CloseGame {
                enabled: game.online && !self.busy,
            });
        }
        hero.extend([Hero::More, Hero::Favorite]);
        hero
    }

    /// Play (`prepareLaunch` then `launch`). `options` is the receiver profile with the game's
    /// own play values over it; `recent` the recently played keys.
    pub fn play(
        &mut self,
        game: &Game,
        options: Value,
        recent: &[String],
        answer: Option<Answer>,
        display: Option<Display>,
    ) -> Vec<Request> {
        if self.busy || !game.installed() || (answer.is_none() && self.launching()) {
            return Vec::new();
        }
        let details = match &self.ask {
            Some(Ask::TakeOver { details, .. }) if answer.is_some() => Some(details.clone()),
            _ => None,
        };
        let source = launch::take_over_source(details.as_ref());
        if answer.is_some() {
            self.ask = None;
        }
        let local = game.host_id == "local" && answer != Some(Answer::ContinueHere);
        // The press resumes exactly when the Play button reads Resume (`playWord`).
        let (_, resume) = launch::play_word(
            game.running(),
            game.host_id == "local",
            self.elsewhere(game),
        );
        let key = game.key();
        let stages = self.checks.get(&game.id).cloned();
        self.launch = Some(launch::advance(
            &launch::start_launch(&key, None),
            &json!({"stages": stages}),
        ));
        self.busy = true;
        self.last = Some(Last {
            game: game.clone(),
            local,
            options: options.clone(),
            recent: recent.to_vec(),
            accepted: false,
            display,
            answered: answer.is_some(),
        });
        self.receiver_attempt = self.receiver_attempt.wrapping_add(1);
        self.last_receiver_error.clear();
        self.last_end.clear();
        let mut start = json!({
            "hostId": game.host_id, "gameId": game.id, "resume": resume, "options": options,
        });
        let merge = |target: &mut Value, extra: &Value| {
            for (k, v) in extra.as_object().into_iter().flatten() {
                target[k] = v.clone();
            }
        };
        let (op, mut payload) = match answer {
            Some(Answer::ContinueHere) => {
                let mut payload = json!({"gameId": game.id, "options": start["options"]});
                merge(&mut payload, &source);
                ("receiver.continue_here", payload)
            }
            Some(Answer::TakeOver) => {
                merge(&mut start, &source);
                start["resume"] = json!(false);
                start["takeOver"] = json!(true);
                ("receiver.start", start)
            }
            Some(Answer::Watch) => {
                start["watch"] = json!(true);
                ("receiver.start", start)
            }
            None => ("receiver.start", start),
        };
        payload["currentDisplay"] = json!(display);
        vec![request(Then::Launched(key), op, payload)]
    }

    /// Poll replies can arrive after a retry of the very same game. The
    /// controller screen and the launch strip must agree on which to apply.
    pub(crate) fn accepts_receiver_status(&self, attempt: u64) -> bool {
        self.receiver_attempt == attempt
            && !self.busy
            && self
                .last
                .as_ref()
                .is_some_and(|l| !l.local && (l.accepted || self.launching()))
    }

    /// A held Play that is not sent leaves the page as before the press.
    pub fn drop_start(&mut self) {
        self.busy = false;
        self.launch = None;
    }

    /// The poll a launch in flight waits on (every 750 ms).
    pub fn poll(&self) -> Option<Request> {
        if self.last.as_ref()?.local {
            return self
                .launching()
                .then(|| request(Then::HostStatus, "control", json!({"type": "status"})));
        }
        self.accepts_receiver_status(self.receiver_attempt)
            .then(|| {
                request(
                    Then::ReceiverStatus(self.receiver_attempt),
                    "receiver.status",
                    json!({}),
                )
            })
    }

    pub fn cancel(&mut self) -> Vec<Request> {
        if !self.launching() || self.busy {
            return Vec::new();
        }
        let Some(launch) = self.launch.clone() else {
            return Vec::new();
        };
        let local = self.last.as_ref().is_none_or(|l| l.local);
        let id = launch
            .game
            .split_once(':')
            .map_or("", |(_, id)| id)
            .to_owned();
        let payload = if !local {
            None
        } else if launch.updating {
            Some(json!({"type": "cancel-local-preparation", "game": id}))
        } else {
            launch.generation.map(|generation| {
                json!({"type": "cancel-local-preparation", "game": id, "generation": generation})
            })
        };
        self.busy = true;
        match (local, payload) {
            (false, _) => vec![request(Then::Cancelled, "receiver.disconnect", json!({}))],
            (true, Some(payload)) => vec![request(Then::Cancelled, "control", payload)],
            // Nothing on the host to stop yet: the strip just ends.
            (true, None) => {
                self.busy = false;
                self.launch = None;
                Vec::new()
            }
        }
    }

    fn again(&mut self, answer: Option<Answer>, display: Option<Display>) -> Vec<Request> {
        let Some(last) = self.last.clone() else {
            return Vec::new();
        };
        self.play(&last.game, last.options, &last.recent, answer, display)
    }

    /// A launch choice's button.
    pub fn retry_runtime(&mut self, key: &str, display: Option<Display>) -> Vec<Request> {
        if self.last.as_ref().is_some_and(|l| l.game.key() == key) {
            self.again(None, display)
        } else {
            vec![]
        }
    }
    pub fn choose(&mut self, id: &str, display: Option<Display>) -> Vec<Request> {
        if id == "resolve"
            && !self.busy
            && self.recovery.requirement == Some("runtime")
            && self
                .launch
                .as_ref()
                .and_then(|l| l.choice.as_ref())
                .is_some_and(|c| c.kind == "steam_requirement")
        {
            self.busy = true;
            return vec![request(
                Then::RuntimeSetup,
                "steam.runtime.setup",
                json!({}),
            )];
        }
        self.choose_recovery(id, display)
    }

    /// An answer to the take-over question.
    pub fn answer(&mut self, answer: Answer, display: Option<Display>) -> Vec<Request> {
        let Some(Ask::TakeOver { code, details }) = &self.ask else {
            return Vec::new();
        };
        let Some(last) = &self.last else {
            return Vec::new();
        };
        let Some(prompt) = launch::take_over_prompt(
            code,
            details,
            &last.game.title,
            last.game.host_id == "local",
        ) else {
            return Vec::new();
        };
        let offered = match answer {
            Answer::TakeOver => true,
            Answer::ContinueHere => prompt.secondary.is_some(),
            Answer::Watch => prompt.watch.is_some(),
        };
        if !offered || self.busy {
            return Vec::new();
        }
        self.again(Some(answer), display)
    }

    /// The launch reached Playing a while ago: the strip returns into the button.
    pub fn shown_playing(&mut self, key: &str) {
        if self
            .launch
            .as_ref()
            .is_some_and(|l| l.game == key && l.stage == "playing" && l.choice.is_none())
        {
            if let Some(t) = &mut self.trial
                && t.game == key
            {
                t.launched = true
            }
            self.launch = None;
        }
    }

    pub fn confirm_download(&mut self, game: &Game) -> Vec<Request> {
        // Work on another game does not stand in the way: the answer was yes.
        if !self.caps(game).download
            || self.requested_copy.as_ref().is_none_or(|(key, store, id)| {
                *key != game.key()
                    || game.text("store") != Some(store.as_str())
                    || store_game_id(game).as_ref() != Some(id)
            })
        {
            return vec![];
        }
        self.requested_copy = None;
        self.job(game, "install")
    }
    pub fn download(&mut self, game: &Game, host_name: &str) -> Vec<Request> {
        use super::dialogs::{Download, download_rule};
        match download_rule(
            Some("local"),
            &game.host_id,
            game.online && self.caps(game).download,
        ) {
            Download::Start => return self.job(game, "install"),
            Download::Confirm(_) => {
                if let (Some(store), Some(id)) = (game.text("store"), store_game_id(game)) {
                    self.requested_copy = Some((game.key(), store.into(), id));
                    self.download_prompt = Some((game.key(), host_name.into()))
                }
            }
            Download::None => {
                self.notify(tr("This game does not support managed downloads."), true)
            }
        }
        vec![]
    }
    /// Update, Verify or Repair from the game panel (`manageInstallation`).
    pub fn maintain(&mut self, game: &Game, kind: &str) -> Vec<Request> {
        if game.host_id != "local" && !(kind == "uninstall" && self.caps(game).uninstall) {
            self.notify(tr("Manage this installation on its host"), false);
            return Vec::new();
        }
        if kind == "uninstall" {
            if !self.caps(game).uninstall {
                return vec![];
            }
            self.uninstall_error.remove(&game.key());
            let req = self.job(game, kind);
            #[cfg(test)]
            if let Some(call) = req.first() {
                crate::views::game::GAME_CALLS
                    .with_borrow_mut(|v| v.push((call.op, call.payload.clone())))
            }
            return req;
        }
        self.job(game, kind)
    }

    fn change(&mut self, game: &Game, field: &str, value: Value) -> Vec<Request> {
        if self.busy {
            return Vec::new();
        }
        self.busy = true;
        let path = format!("/{}/{field}", game.id);
        vec![request(
            Then::Changed(game.key()),
            "feature",
            play_record::ask(&game.host_id, &path, "PUT", Some(json!({ field: value }))),
        )]
    }

    pub fn set_status(&mut self, game: &Game, status: &str) -> Vec<Request> {
        self.change(game, "status", json!(status))
    }

    pub fn set_rating(&mut self, game: &Game, rating: Option<u64>) -> Vec<Request> {
        self.change(game, "rating", json!(rating))
    }

    pub fn screenshot(&mut self, game: &Game) -> Vec<Request> {
        if self.busy || game.host_id != "local" {
            return Vec::new();
        }
        self.busy = true;
        vec![request(
            Then::Screenshot(game.key()),
            "play.screenshot",
            json!({"game": game.id}),
        )]
    }
}
mod reply;
#[cfg(test)]
mod tests;
