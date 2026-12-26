//! Every screen of the app, filled with made-up data and drawn without a window, so that a
//! change can be compared picture by picture. A scene is a name, the variants it is drawn in
//! and a function that fills the app; `transitions.rs` has the motions as strips of frames.
//!
//! With `MYGS_GALLERY=<dir>` the ignored test `gallery::draw` writes `<dir>/<area>/<name>.png`;
//! `MYGS_GALLERY_ONLY=<prefix>` draws only the names that start so, such as `library/` or
//! `dialogs/uninstall`; `$` at its end asks for that one name, and commas part several.
//! `MYGS_GALLERY_GAMES=<dir>` puts invented games with painted covers in it (`showcase.rs`).
//! `MYGS_GALLERY_SCALE=2` draws a dense screen. `tools/gallery-sheets.sh <dir>` joins them in
//! sheets.
// tests/tokens.rs reads a file up to this attribute.
#[cfg(test)]
use crate::{
    app::{App, Message},
    i18n::Language,
    input::InputMode,
    overlay::Live,
    state::downloads::Then as Jobs,
    test_support::{Asked, Shot, Stage, logo},
    ui::cover::Art,
    views::{
        downloads, game,
        library::{self, Msg as LibraryMsg},
        settings as prefs, store,
    },
};
use iced::{Size, mouse};
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

mod art;
mod devices_page;
mod dialogs_over;
mod downloads_page;
mod focus;
mod game_page;
mod keyboard;
mod library_page;
mod live_overlay;
mod notices;
mod panel;
mod settings_pages;
mod shell;
mod showcase;
mod store_page;
mod transitions;

/// An area and its scenes. The transitions are a table of their own.
const AREAS: [(&str, &[Scene]); 12] = [
    ("shell", shell::SCENES),
    ("library", library_page::SCENES),
    ("game", game_page::SCENES),
    ("panel", panel::SCENES),
    ("downloads", downloads_page::SCENES),
    ("devices", devices_page::SCENES),
    ("store", store_page::SCENES),
    ("settings", settings_pages::SCENES),
    ("dialogs", dialogs_over::SCENES),
    ("notifications", notices::SCENES),
    ("overlay", live_overlay::SCENES),
    ("keyboard", keyboard::SCENES),
];

/// A name, its variants and what fills the app.
///
/// Every scene is drawn dark, in English, at 1280 x 820 with the pad's focus where the screen
/// puts it. `*` adds every theme, language and size; else each letter adds one picture that
/// differs in that alone: `l`ight, `a`rabic, `s`mall window, `b`ig window, focus walked to the
/// `m`iddle or to the end (`z`), the mouse over the focused control (`h`).
pub struct Scene(&'static str, &'static str, fn(&mut Room));

const MIDDLE: Size = crate::window::SIZE;
const SMALL: Size = Size::new(800., 560.);
const BIG: Size = Size::new(1920., 1080.);

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    First,
    Middle,
    Last,
    Hover,
}

#[derive(Clone, Copy)]
pub struct Look {
    arabic: bool,
    size: Size,
    focus: Focus,
}

const PLAIN: Look = Look {
    arabic: false,
    size: MIDDLE,
    focus: Focus::First,
};

impl Look {
    fn of(vary: &str) -> Vec<Self> {
        let mut looks = vec![PLAIN];
        for letter in vary.chars() {
            let mut look = PLAIN;
            match letter {
                '*' => {
                    looks.clear();
                    for arabic in [false, true] {
                        looks.extend([MIDDLE, SMALL, BIG].map(|size| Look {
                            arabic,
                            size,
                            ..PLAIN
                        }));
                    }
                    continue;
                }
                'a' => look.arabic = true,
                's' => look.size = SMALL,
                'b' => look.size = BIG,
                'm' => look.focus = Focus::Middle,
                'z' => look.focus = Focus::Last,
                'h' => look.focus = Focus::Hover,
                _ => unreachable!("no variant {letter}"),
            }
            looks.push(look);
        }
        looks
    }

    /// What follows the scene's name in the picture's.
    fn suffix(&self) -> String {
        let parts = [
            (self.arabic, "-ar"),
            (self.size == SMALL, "-800"),
            (self.size == BIG, "-1920"),
            (self.focus == Focus::Middle, "-mid"),
            (self.focus == Focus::Last, "-last"),
            (self.focus == Focus::Hover, "-hover"),
        ];
        let parts = parts.into_iter().filter(|(on, _)| *on);
        parts.map(|(_, word)| word).collect()
    }
}

thread_local! { static DRAWING: Cell<bool> = const { Cell::new(false) }; }

/// This thread fills or draws a scene.
pub(crate) fn drawing() -> bool {
    DRAWING.get()
}

/// The app being filled. Its messages take the way they take in the window; what they ask of
/// the host is never sent, and what they scroll is scrolled in the picture.
pub struct Room {
    pub app: App,
    /// The live overlay's own window, in place of the app's.
    pub live: Option<Live>,
    asked: Vec<Asked>,
    /// The wheel, after all the scene did.
    wheel: Option<&'static str>,
    /// The moment of the messages in a strip.
    clock: Option<Instant>,
    pub arabic: bool,
    /// What the mouse is over in the `-hover` picture, when it isn't the focused control.
    pub under: Option<&'static str>,
}

pub const HOST: &str = "Studio";

impl Room {
    /// The app as it starts, no reply yet.
    fn new(look: &Look) -> Self {
        assert!(
            std::env::var_os(SHUT_IN).is_some(),
            "a scene outside `shut_in`"
        );
        DRAWING.set(true);
        let mut app = App::default();
        app.window_size = look.size;
        app.family = "xbox".into();
        app.language = if look.arabic {
            Language::Ar
        } else {
            Language::En
        };
        app.input.mode = InputMode::Controller;
        Self {
            app,
            live: None,
            asked: vec![],
            wheel: None,
            clock: None,
            arabic: look.arabic,
            under: None,
        }
    }

    pub fn send(&mut self, message: Message) {
        let task = self.app.update_at(message, self.clock);
        self.keep(task);
    }

    /// The scrolls of a task. `bridge::call` waits for ever in here; nothing else may reach out.
    pub fn keep<M: 'static>(&mut self, task: iced::Task<M>) {
        // Leaving the app takes no `bridge::call`: polled, it would end this device's own host.
        assert!(!self.app.quitting, "a scene leaves the app");
        use iced::futures::{StreamExt, task::noop_waker_ref};
        use std::task::{Context, Poll};
        let Some(mut stream) = iced_runtime::task::into_stream(task) else {
            return;
        };
        let mut now = Context::from_waker(noop_waker_ref());
        while let Poll::Ready(Some(action)) = stream.poll_next_unpin(&mut now) {
            if let iced_runtime::Action::Widget(operation) = action {
                self.asked.push(operation);
            }
        }
    }

    pub fn library(&mut self, m: LibraryMsg) {
        self.send(Message::Library(m));
    }
    pub fn game(&mut self, m: game::Msg) {
        self.send(Message::Game(m));
    }
    /// One of the game page's controls. A click changes to the mouse, which shows no focus.
    pub fn press(&mut self, key: &str) {
        let mode = self.app.input.mode;
        self.game(game::Msg::Press(key.into()));
        self.send(Message::Input(mode));
        self.land();
    }
    /// A press on the pad, in the order the controls are in: Arabic mirrors left and right, but
    /// not on the keyboard.
    pub fn pad(&mut self, action: &'static str) {
        let mirrored = self.arabic && !crate::osk::up(&self.app);
        let action = match action {
            "left" if mirrored => "right",
            "right" if mirrored => "left",
            action => action,
        };
        self.send(Message::Pad(action, "xbox"));
        self.land();
    }
    pub fn pads(&mut self, actions: &[&'static str]) {
        for action in actions {
            self.pad(action);
        }
    }
    pub fn focus(&mut self, key: &str) {
        self.app.focus.focus(key.to_owned());
        let task = self.app.apply(crate::state::navigation::Outcome::Nothing);
        self.keep(task);
        self.land();
    }
    fn focused(&self) -> String {
        self.app.focus.focused.clone().unwrap_or_default()
    }

    /// This host's settings and its two paired devices.
    pub fn boot(&mut self) {
        self.boot_with(json!({}));
    }
    pub fn boot_with(&mut self, over: Value) {
        let mut settings = json!({"view": "grid", "favorites": ["local:g01", "local:g08"],
            "hidden": ["local:g06"],
            "language": if self.arabic { "ar" } else { "en" },
            "sounds": true, "soundVolume": 70, "updateCheck": true, "updateChannel": "stable",
            "receiver": {"width": null, "height": null, "fps": 60, "bitrateKbps": 20000}});
        for (key, value) in over.as_object().into_iter().flatten() {
            settings[key] = value.clone();
        }
        self.send(Message::Bootstrapped(Ok(json!({"settings": settings,
            "profiles": [{"id": "den", "name": "Den"}, {"id": "attic", "name": "Attic"}],
            "localAvailable": true, "localHostName": HOST}))));
        self.app.game.stores = stores();
        self.app.game.stores_loaded = true;
        // This device was looked at before: what comes now is new.
        self.app.asks.noticed(&json!({"notifications": []}));
    }

    pub fn read(&mut self, host: &str, online: bool, games: Vec<Value>) {
        let games = json!({"online": online, "games": games});
        self.library(LibraryMsg::Read(host.into(), Ok(games)));
    }

    /// The Library with `count` titles, every state a tile can have among them.
    pub fn shelf(&mut self, count: usize) {
        self.boot();
        self.fill(count);
    }
    pub fn fill(&mut self, count: usize) {
        self.read("local", true, (0..count).map(title).collect());
        self.read("den", true, vec![]);
        if count > 5 {
            let mut away = title(9);
            away["installed"] = json!(false);
            away["store"] = json!("amazon");
            away["install_capabilities"] = json!(["install"]);
            self.read("den", true, vec![title(2), away, title(11)]);
            self.read("attic", true, vec![title(60)]);
            self.read("attic", false, vec![]);
            self.jobs(json!([
                job("a", "g03", "running", 0.62),
                job("b", "g10", "paused_by_user", 0.3),
            ]));
        }
        self.art();
        library::restore_focus(&mut self.app);
        self.land();
    }

    /// Covers for every game but those without art, and nothing in the title bar.
    pub fn art(&mut self) {
        for game in &self.app.library.games {
            if game.raw["art"] == false {
                continue;
            }
            let (art, grey) = art::baked(&game.title);
            if let Some(grey) = grey {
                self.app.covers.grey.insert(game.key(), grey);
            }
            self.app.covers.art.insert(game.key(), art);
        }
        self.app.connection = None;
        // The app keeps the last few logos: the first games' are put in last.
        let games = self.app.library.games.iter().rev();
        let logos: Vec<_> = games
            .filter_map(|game| Some((game.key(), showcase::logo(&game.title)?)))
            .collect();
        for (key, logo) in logos {
            library::logo::show(&mut self.app, &key, logo);
        }
    }

    /// A newer MyGS was found, and its update is at `step`.
    pub fn app_update(&mut self, step: Option<crate::state::app_update::Step>) {
        use crate::views::app_update::Msg;
        let reply = json!({"version": "99.0.0", "page": "https://p", "inPlace": true});
        self.send(Message::AppUpdate(Msg::Checked(Ok(reply))));
        if let Some(step) = step {
            self.app.update.step = step;
            self.app.banners = Default::default();
            self.send(Message::Unhover(String::new()));
        }
    }

    pub fn jobs(&mut self, jobs: Value) {
        let all = jobs.as_array().unwrap().iter();
        let active = all.filter(|job| job["phase"]["state"] == "running").count();
        let summary = json!({"bytes_per_second": 12_000_000 * active, "active": active,
            "free_space": 412_000_000_000_u64});
        let list = Ok(json!({"jobs": jobs, "summary": summary}));
        let then = Jobs::Listed("local".into());
        self.send(Message::Downloads(downloads::Msg::Reply(then, list)));
    }

    /// The page of this copy, opened by its title's tile.
    pub fn open(&mut self, key: &str) {
        let library = &self.app.library;
        let mine = |i: &usize| library.games[*i].key() == key;
        let titles = library.titles();
        let title = titles.iter().find(|t| t.variants.iter().any(mine));
        let tile = title.unwrap_or_else(|| panic!("no game {key}")).key.clone();
        self.library(LibraryMsg::Open(tile));
        if self.app.route.selected.as_deref() != Some(key) {
            self.app.route.selected = Some(key.into());
            self.game(game::Msg::Poll);
        }
        self.app.game.record_now = Some(1_766_390_400.);
        self.land();
    }
    pub fn logo(&mut self, key: &str) {
        library::logo::show(&mut self.app, key, logo());
    }

    /// Every motion that the app itself keeps the clock of is over.
    pub fn land(&mut self) {
        if self.clock.is_some() {
            return;
        }
        let end = Instant::now() + Duration::from_secs(1);
        for now in [end, end + Duration::from_secs(1)] {
            self.frame(now);
        }
        if self.app.glide.is_some() || self.app.shelf_motion.moving() {
            self.send(Message::Tick(end));
        }
    }
    fn frame(&mut self, now: Instant) {
        self.game(game::Msg::Frame(now));
        let queue = downloads::Msg::MotionFrame(now);
        self.send(Message::Downloads(queue));
        self.send(Message::Settings(prefs::Msg::ScrollFrame(now)));
    }

    /// The pad goes down until nothing moves, then right in a row or a grid. A dialog that
    /// opens on its last button goes up instead, and the Shelf goes along its covers.
    /// `Middle` comes half of the way back.
    fn walk(&mut self, focus: Focus) {
        let covers = self.app.library.shelf_view && self.focused().starts_with("tile:");
        let mut steps = vec![];
        for (on, back) in [("down", "up"), ("right", "left")] {
            let key = self.focused();
            let values = [
                "settings:",
                "panel:",
                "filter",
                "record:",
                "add-",
                "result-",
            ];
            if on == "down" && covers || on == "right" && values.iter().any(|v| key.starts_with(v))
            {
                continue;
            }
            let before = steps.len();
            self.follow(on, back, &mut steps);
            if steps.len() == before && !self.app.route.modal.is_empty() {
                self.follow(back, on, &mut steps);
            }
        }
        if focus == Focus::Middle {
            for (_, back) in steps.iter().rev().take(steps.len() / 2) {
                self.pad(back);
            }
        }
    }
    fn follow(
        &mut self,
        on: &'static str,
        back: &'static str,
        steps: &mut Vec<(&'static str, &'static str)>,
    ) {
        let mut seen = HashSet::from([self.focused()]);
        while steps.len() < 90 {
            self.pad(on);
            if !seen.insert(self.focused()) {
                break;
            }
            steps.push((on, back));
        }
    }

    /// The end of a list that no focus reaches, as the wheel gets there.
    pub fn end_of(&mut self, list: &'static str) {
        self.wheel = Some(list);
    }

    fn still(&mut self, look: &Look) -> image::RgbaImage {
        if let Some(live) = &self.live {
            let (mut stage, view) = (Stage::new(live.size), live.view());
            let times = [0., 6000.];
            return stage.frame(view, &times, None, NOWHERE, &mut self.asked).0;
        }
        let mut stage = Stage::new(look.size);
        stage.theme = self.app.theme();
        if let Ok(scale) = std::env::var("MYGS_GALLERY_SCALE") {
            stage.scale = scale.parse().unwrap();
        }
        let mut cursor = NOWHERE;
        // A first picture puts the scrolls in their place, before the focus brings its control
        // into view: in the app the two never come in one frame.
        let mode = std::mem::replace(&mut self.app.input.mode, InputMode::Mouse);
        shot(&mut stage, self, &[0.], NOWHERE);
        self.app.input.mode = mode;
        if let Some(list) = self.wheel {
            shot(&mut stage, self, &[5.], NOWHERE);
            let end = iced::widget::scrollable::AbsoluteOffset { x: 0., y: 99_999. };
            self.keep::<Message>(iced::widget::operation::scroll_to(list, end));
        }
        if look.focus == Focus::Hover {
            let key = self.under.map_or_else(|| self.focused(), str::to_owned);
            self.send(Message::Input(InputMode::Mouse));
            let found = stage.find(self.app.view_with_accessibility(true), &key);
            let found = found.unwrap_or_else(|| panic!("{key} is not drawn"));
            self.send(Message::Hover(key));
            cursor = mouse::Cursor::Available(found.center());
        }
        shot(&mut stage, self, &[10., 6000.], cursor).0
    }
}

const NOWHERE: mouse::Cursor = mouse::Cursor::Unavailable;

/// The app as it is now, in a window that lives on.
fn shot(stage: &mut Stage, room: &mut Room, times: &[f32], cursor: mouse::Cursor) -> Shot {
    let mut asked = std::mem::take(&mut room.asked);
    library::ambient::show(&mut room.app, |game| {
        let art = || showcase::back(&game.title).unwrap_or_else(|| art::ground(&game.title));
        (game.raw["art"] != false).then(|| crate::test_support::png(&art()))
    });
    // Built as `Stage::find` needs it; it draws the same.
    let view = room.app.view_with_accessibility(true);
    stage.frame(view, times, None, cursor, &mut asked)
}

/// Opens this row of a recomp's question, which the owner has had the time to read.
pub fn open_row(r: &mut Room, row: usize) {
    r.app.settings_page.recomp.as_mut().unwrap().since = None;
    // The app went to the top when it opened, not after the focus moved on.
    r.asked.clear();
    r.focus(&format!("settings:dialog:change:{row}"));
    r.pad("confirm");
}

/// What the stores of this host can do.
pub fn stores() -> Vec<Value> {
    let all = "account download update uninstall verify repair import launch";
    let all: Vec<_> = all.split(' ').collect();
    let stores = [
        ("steam", "steam", "Steam"),
        ("epicgames", "epic", "Epic Games"),
        ("gog", "gog", "GOG"),
        ("amazon", "amazon", "Amazon Games"),
    ];
    let entry = |(source, id, name)| {
        json!({"source": source, "capabilities": {"supported": all},
            "identity": {"id": id, "name": name, "icon": format!("/sources/{source}.svg")}})
    };
    stores.map(entry).to_vec()
}

pub const LONG: &str = "The Extraordinarily Long Voyage of Captain Marigold and the Seventeen \
    Lighthouses: Definitive Anniversary Edition";
const TITLES: &str = "Amber Tide|Ash and Ivy|Beacon Hollow|Brass Orchard|Cinder Road|\
    Clockwork Fen|Copper Sky|Dawn Harbor|Dust Parade|Echo Garden|Ember Lines|Fable of Salt|\
    Fern Gully Racers|Frostlight|Gale Runner|Glass Meadow|Gravel Kings|Harbor Nine|\
    Hollow Compass|Icefall|Ink and Iron|Ivory Circuit|Juniper Lane|Kite Season|Lantern Bay|\
    Last Ferry North|Lime Street Heist|Longwave|Maple Drift|Marble Hour|Midnight Tram|\
    Moss Kingdom|Neon Almanac|Night Ferry|Northern Pines|Oak and Arrow|Opal Station|\
    Orbit Cafe|Paper Comet|Pebble Quest|Pine Signal|Quartz Valley|Quiet Engine|Rain Atlas|\
    Red Kiln|River of Bells|Rust Horizon|Saffron Gate|Sail and Stone|Silver Moth|\
    Slate Mountain|Snowdrift Inn|Solar Orchard|Summer Static|Tangle Reef|Thistle Down|\
    Tin Rocket|Umber Falls|Velvet Mine|Willow Transit|Attic Story";

/// A made-up game. Every seventh of a store is not installed, every ninth has no art.
pub fn title(i: usize) -> Value {
    let invented = showcase::nth(i);
    let name = invented.map_or_else(|| TITLES.split('|').nth(i).unwrap(), |game| &game.title);
    let kind = invented.map_or("Adventure", |game| &game.kind);
    let about = "A quiet adventure along a coast where every lighthouse keeps a story.";
    let about = invented.map_or(about, |game| &game.about);
    let source = ["steam", "epicgames", "gog", "amazon", "local"][i % 5];
    json!({"id": format!("g{i:02}"), "title": name, "source": source,
        "title_key": format!("name:{}", name.to_lowercase()),
        "source_id": format!("{}", 1000 + i), "installed": i % 7 != 3 || source == "local" || invented.is_some(),
        "launch_ready": true, "art": i % 9 != 4 || invented.is_some(), "version": "1.4.2", "platform": "windows",
        "size": 21_474_836_480_u64 + 1_000_000_000 * i as u64,
        "last_played": 1_766_000_000 - 90_000 * i as i64, "play_secs": 3600 * i,
        "for_you": invented.map(|_| 100 - i as i64),
        "info": {"year": 2019, "genres": if invented.is_some() { json!([kind]) } else { json!([kind, "Puzzle"]) },
            "summary": about}})
}

/// A download of the game `title` made with this id.
pub fn job(id: &str, game: &str, state: &str, fraction: f64) -> Value {
    let total = 21_474_836_480_f64;
    let number = game.trim_start_matches('g').parse::<usize>().unwrap_or(0);
    let store = ["steam", "epic", "gog", "amazon", "steam"][number % 5];
    json!({"id": id, "kind": "download", "store": store, "game_id": format!("{store}:{}", 1000 + number),
        "title": null, "updated": 1_766_300_000, "order": id.as_bytes()[0], "phase": {"state": state},
        "status": "", "payload": {}, "progress": {"fraction": fraction, "done": total * fraction,
            "total": total, "bytes_per_second": 12_582_912, "eta_seconds": 640}})
}

/// A host's question, as its list brings it.
pub fn ask(r: &mut Room, host: &str, ask: Value) {
    use crate::{state::asks::Then::Listed, views::dialogs::question::Msg};
    let Listed { epoch, .. } = r.app.asks.list(host, None, r.app.language).then else {
        unreachable!()
    };
    let (host, want) = (host.to_owned(), None);
    let reply = Ok(json!({ "asks": [ask] }));
    r.send(Message::Asks(Msg::Reply(
        Listed { host, epoch, want },
        reply,
    )));
}

enum Work {
    Still(&'static Scene, Look),
    Strip(&'static transitions::Strip, Look),
}

impl Work {
    fn all() -> Vec<(String, Self)> {
        let mut all = vec![];
        for scene in AREAS.iter().flat_map(|(_, scenes)| *scenes) {
            for look in Look::of(scene.1) {
                let name = format!("{}{}", scene.0, look.suffix());
                all.push((name, Work::Still(scene, look)));
            }
        }
        for strip in transitions::STRIPS {
            for look in Look::of(strip.vary) {
                let name = format!("{}{}", strip.name, look.suffix());
                all.push((name, Work::Strip(strip, look)));
            }
        }
        all
    }

    fn draw(&self) -> image::RgbaImage {
        match self {
            Work::Still(scene, look) => {
                let mut room = Room::new(look);
                scene.2(&mut room);
                if matches!(look.focus, Focus::Middle | Focus::Last) {
                    room.walk(look.focus);
                }
                room.still(look)
            }
            Work::Strip(strip, look) => strip.draw(look),
        }
    }
}

/// No scene leaves the pad's focus on a control that is not there or takes no press.
#[test]
fn every_scene_has_its_focus_on_a_control() {
    shut_in("gallery::every_scene_has_its_focus_on_a_control", focus_all);
}

fn focus_all() {
    // Nothing is there to focus, or the focus was put on a button of the title bar.
    let none = [
        "notifications/empty",
        "shell/start",
        "shell/close-hover",
        "shell/bell-hover",
    ];
    let scenes = AREAS.iter().flat_map(|(_, scenes)| *scenes);
    let scenes = scenes.filter(|scene| !none.contains(&scene.0));
    let work = scenes.map(|scene| (scene.0.to_owned(), scene.2)).collect();
    let failed = spread(work, |name, fill| {
        let mut room = Room::new(&PLAIN);
        fill(&mut room);
        let app = &mut room.app;
        app.input.mode = InputMode::Controller;
        // These walk a list of their own.
        let own = app.typing.is_some() || app.palette.is_some();
        let own = own || app.filter_choice.is_some();
        if room.live.is_some() || own {
            return;
        }
        let focused = app.focus.focused.as_deref().unwrap_or("nothing");
        let (items, _) = app.items();
        let there = focused.starts_with("chrome:") || items.iter().any(|i| i.key == focused);
        assert!(there, "{name}: on {focused}");
    });
    assert!(failed.is_empty(), "focus is lost in {failed:?}");
}

/// Down and Right from where these scenes open, in the usual window and in a small one: the
/// focused control is always whole on screen, and no button of a game's page is crushed.
#[test]
fn the_pad_never_walks_out_of_sight() {
    shut_in("gallery::the_pad_never_walks_out_of_sight", walk_all);
}

fn walk_all() {
    const WALKS: [&str; 27] = [
        "store/front",
        "store/recomps",
        "store/game",
        "store/filter",
        "library/grid",
        "library/filters",
        "library/long-and-missing",
        "library/shelf",
        "library/menu",
        "library/add-runs",
        "library/add-which",
        "library/add-art",
        "library/edit-art",
        "game/page",
        "game/long-and-missing",
        "game/extension",
        "game/screenshots",
        "game/players-eight",
        "game/save-upload",
        "game/launch-tool-choice",
        "game/launch-cloud-choice",
        "panel/installer",
        "panel/installer-choose",
        "panel/saves-move-files",
        "panel/saves-move",
        "panel/maintenance",
        "panel/source",
    ];
    let scenes = AREAS.iter().flat_map(|(_, scenes)| *scenes);
    let walks: Vec<_> = WALKS.into_iter().chain(focus::PAGES).collect();
    let scenes = scenes.filter(|scene| walks.contains(&scene.0));
    let sized = scenes.flat_map(|scene| [(scene, MIDDLE), (scene, SMALL)]);
    let work: Vec<_> = sized
        .map(|(scene, size)| (format!("{} {size:?}", scene.0), (scene.2, size)))
        .collect();
    assert_eq!(work.len(), 2 * walks.len());
    let failed = spread(work, |name, (fill, size)| {
        let mut room = Room::new(&Look { size, ..PLAIN });
        fill(&mut room);
        let mut stage = Stage::new(size);
        let mut sight = |room: &mut Room, key: &str| {
            shot(&mut stage, room, &[0.], NOWHERE);
            stage.sight(room.app.view_with_accessibility(true), key)
        };
        let actions = |i: &crate::focus::Item| i.group.as_deref() == Some("actions");
        for item in room.app.items().0.into_iter().filter(actions) {
            let Some((place, _)) = sight(&mut room, &item.key) else {
                panic!("{name}: no {}", item.key);
            };
            assert!(place.width > 40. && place.height > 30., "{name}: {place:?}");
            assert!(place.x + place.width < size.width, "{name}: {place:?}");
        }
        // Why it asks is in sight with the answers.
        if name.starts_with("game/launch-") {
            let (place, clip) = sight(&mut room, game::hero::BUTTONS).unwrap();
            let end = clip.y + clip.height + 0.5;
            assert!(place.y + place.height <= end, "{name}: {place:?}");
        }
        for action in ["down", "right"] {
            let mut seen = HashSet::new();
            while seen.len() < 40 && seen.insert(room.focused()) {
                let key = room.focused();
                let (place, clip) =
                    sight(&mut room, &key).unwrap_or_else(|| panic!("{name}: {key} is not drawn"));
                let whole =
                    place.y >= clip.y - 0.5 && place.y + place.height <= clip.y + clip.height + 0.5;
                let higher = place.height > clip.height && place.intersects(&clip);
                // The Library's first row leaves the header in view, which takes from the covers
                // in the smallest window.
                let first = clip.y + crate::tokens::HEADER_HEIGHT + crate::tokens::GRID_TOP;
                let top_row = key.starts_with("tile:") && (place.y - first).abs() < 1.;
                let seen_enough = whole || higher || top_row && size == SMALL;
                assert!(seen_enough, "{name}: {key} at {place:?} in {clip:?}");
                if action == "right" && key.starts_with("record:") {
                    break;
                }
                room.pad(action);
            }
        }
    });
    assert!(failed.is_empty(), "out of sight: {failed:?}");
}

const SHUT_IN: &str = "MYGS_GALLERY_SHUT_IN";

/// Runs the test `name`, whose body this is, in a process of its own that has an empty home and
/// runtime folder, no session bus and no program to start. Whatever a scene does by mistake, the
/// app and the host in use on this device stay out of reach.
fn shut_in(name: &str, test: impl FnOnce()) {
    if std::env::var_os(SHUT_IN).is_some() {
        let clock = clock();
        let _guard = clock.enter();
        return test();
    }
    let empty = tempfile::tempdir().unwrap();
    // The bridge refuses a socket behind a link.
    let folder = empty.path().canonicalize().unwrap();
    let mut own = std::process::Command::new(std::env::current_exe().unwrap());
    own.args(["--exact", name, "--include-ignored", "--nocapture"]);
    own.env_clear().env(SHUT_IN, "1").env("LANG", "C.UTF-8");
    own.env("PATH", "/nonexistent");
    own.envs(["HOME", "XDG_RUNTIME_DIR"].map(|key| (key, &folder)));
    let kept = [
        "TMPDIR",
        "MYGS_GALLERY",
        "MYGS_GALLERY_ONLY",
        "MYGS_GALLERY_SCALE",
        "MYGS_GALLERY_GAMES",
    ];
    own.envs(
        kept.iter()
            .filter_map(|key| Some((key, std::env::var_os(key)?))),
    );
    assert!(own.status().unwrap().success(), "{name} failed, see above");
}

/// Some screens make a timer; none is ever waited for.
fn clock() -> tokio::runtime::Runtime {
    let mut clock = tokio::runtime::Builder::new_current_thread();
    clock.enable_time().build().unwrap()
}

/// `each` on every one of `work`, on several threads. Returns the names of those that failed.
fn spread<T: Send>(work: Vec<(String, T)>, each: impl Fn(&str, T) + Sync) -> Vec<String> {
    let (work, failed) = (Mutex::new(VecDeque::from(work)), Mutex::new(vec![]));
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(12));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let clock = clock();
                let _guard = clock.enter();
                loop {
                    let next = work.lock().unwrap().pop_front();
                    let Some((name, one)) = next else { break };
                    if catch_unwind(AssertUnwindSafe(|| each(&name, one))).is_err() {
                        failed.lock().unwrap().push(name);
                    }
                }
            });
        }
    });
    failed.into_inner().unwrap()
}

#[test]
#[ignore = "writes PNGs to MYGS_GALLERY"]
fn draw() {
    shut_in("gallery::draw", draw_all);
}

fn draw_all() {
    let dir = std::env::var("MYGS_GALLERY").expect("set MYGS_GALLERY");
    let only = std::env::var("MYGS_GALLERY_ONLY").unwrap_or_default();
    let work = Work::all().into_iter();
    let wanted = |name: &str| {
        only.split(',').any(|only| match only.strip_suffix('$') {
            Some(only) => name == only,
            None => name.starts_with(only),
        })
    };
    let work = work.filter(|(name, _)| wanted(name)).collect();
    let failed = spread(work, |name, one: Work| {
        let path = std::path::Path::new(&dir).join(format!("{name}.png"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        one.draw().save(&path).unwrap();
        println!("{}", path.display());
    });
    assert!(failed.is_empty(), "not drawn: {failed:?}");
}

/// The variants of the enum `name` in this source.
fn variants(source: &str, name: &str) -> Vec<String> {
    let body = source
        .split_once(&format!("pub enum {name} {{\n"))
        .unwrap()
        .1;
    let body = body.split_once("\n}").unwrap().0;
    let own = |line: &&str| line.starts_with("    ") && line[4..].starts_with(char::is_uppercase);
    let word = |line: &str| {
        line.trim()
            .split(['(', ' ', ','])
            .next()
            .unwrap()
            .to_owned()
    };
    body.lines().filter(own).map(word).collect()
}

#[test]
fn every_scene_can_be_built_and_has_a_name_of_its_own() {
    shut_in(
        "gallery::every_scene_can_be_built_and_has_a_name_of_its_own",
        build_all,
    );
}

fn build_all() {
    let host = host_in_reach();
    let mut names = HashMap::new();
    for (name, _) in Work::all() {
        *names.entry(name).or_insert(0) += 1;
    }
    names.retain(|_, count| *count > 1);
    assert!(names.is_empty(), "twice: {names:?}");
    let mut work = vec![];
    for (area, scenes) in AREAS {
        for scene in scenes {
            assert!(scene.0.starts_with(&format!("{area}/")), "{}", scene.0);
            work.push((scene.0.to_owned(), scene.2));
        }
    }
    for strip in transitions::STRIPS {
        work.push((strip.name.to_owned(), strip.start));
    }
    // What a new one is easily forgotten of: the app's dialogs, the panel's tabs and Settings.
    let seen = Mutex::new(HashSet::new());
    let failed = spread(work, |_, fill| {
        let mut room = Room::new(&PLAIN);
        fill(&mut room);
        // An icon that does not exist fails here.
        drop(room.app.view());
        let app = &room.app;
        let dialog = app.dialogs.open.as_ref().map(|d| {
            let words = format!("{d:?}");
            words.split([' ', '(']).next().unwrap().to_owned()
        });
        let tab = app.panel.as_ref().map(|p| p.tab.key());
        let category = app.settings_page.category.map(str::to_owned);
        seen.lock()
            .unwrap()
            .extend([dialog, tab, category].into_iter().flatten());
    });
    assert!(failed.is_empty(), "not built: {failed:?}");
    let called = host.accept().map(|_| ()).unwrap_err().kind();
    assert_eq!(called, std::io::ErrorKind::WouldBlock);
    let seen = seen.into_inner().unwrap();
    let dialogs = variants(include_str!("state/dialogs.rs"), "Dialog");
    assert!(dialogs.len() > 10, "{dialogs:?}");
    let tabs = crate::state::game_panel::Tab::ALL.map(|tab| tab.key());
    let categories = crate::state::settings::CATEGORIES.map(|(name, _)| name.to_owned());
    let all = dialogs.into_iter().chain(tabs).chain(categories);
    let forgotten: Vec<_> = all.filter(|name| !seen.contains(name)).collect();
    assert!(forgotten.is_empty(), "no scene shows {forgotten:?}");
}

/// A socket where the bridge looks for this device's host. Nobody answers.
fn host_in_reach() -> std::os::unix::net::UnixListener {
    use std::os::unix::fs::PermissionsExt;
    let private = |path: &std::path::Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
    };
    let runtime = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
    assert!(std::fs::read_dir(&runtime).unwrap().next().is_none());
    let folder = runtime.join(mygs_bridge::instance().unwrap().daemon_directory);
    std::fs::create_dir(&folder).unwrap();
    private(&folder, 0o700);
    let socket = folder.join("control.sock");
    let host = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    private(&socket, 0o600);
    host.set_nonblocking(true).unwrap();
    host
}

/// The bridge does find `host_in_reach`, so its silence means something; a scene does not get
/// that far, whether it asks the host or leaves the app.
#[test]
fn a_scene_reaches_no_socket() {
    // One that the bridge hands on to the host as it is.
    const OP: &str = "group.status";
    shut_in("gallery::a_scene_reaches_no_socket", || {
        let host = host_in_reach();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        let wait = Duration::from_secs(2);
        let mut room = Room::new(&PLAIN);
        let asked = crate::bridge::call(OP, json!({}));
        assert!(runtime.block_on(async { tokio::time::timeout(wait, asked).await.is_err() }));
        room.keep(iced::Task::perform(
            crate::bridge::call(OP, json!({})),
            |_| (),
        ));
        let leave = AssertUnwindSafe(|| {
            let task = room.app.quit(true, true);
            room.keep(task);
        });
        assert!(catch_unwind(leave).is_err());
        assert!(host.accept().is_err(), "a scene called");
        let real = mygs_bridge::bridge::dispatch_typed(OP.into(), json!({}));
        let _ = runtime.block_on(async { tokio::time::timeout(wait, real).await });
        assert!(host.accept().is_ok(), "the bridge looks elsewhere");
    });
}
