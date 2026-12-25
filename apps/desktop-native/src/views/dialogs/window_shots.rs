//! The windows and menus on the shared parts, drawn with the overlays they slide in, for the
//! owner's review. Run with `MYGS_SNAPSHOTS=<dir>`.
use crate::app::{App, Message};
use crate::i18n::Language;
use crate::input::InputMode;
use crate::state::game_page::Then as GameThen;
use crate::state::stores::Then as StoreThen;
use crate::test_support::Stage;
use crate::test_support::cover;
use crate::ui::button::{self, Look};
use crate::views::library::add::Event;
use crate::views::settings::accounts;
use crate::views::{devices, game, library};
use crate::{tokens, ui};
use iced::widget::container;
use iced::{Element, Length, Size, mouse};
use serde_json::{Value, json};

const WIDE: Size = Size::new(1280., 820.);
const SMALL: Size = Size::new(800., 560.);
/// Long enough before the picture for everything to have come to rest.
const SETTLED: f32 = -1000.;

fn nav(app: &mut App, action: &'static str) {
    drop(app.update(Message::Navigate(InputMode::Controller, action)));
}
fn press(app: &mut App, key: &str) {
    drop(app.update(Message::Game(game::Msg::Press(key.into()))));
}

fn library_app() -> App {
    let mut app = App::default();
    drop(app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"language": "en", "view": "grid", "favorites": [],
                     "hidden": []},
        "profiles": [{"id": "den", "name": "Den"}],
        "localAvailable": true,
    })))));
    app.game.stores = vec![json!({
        "source": "steam",
        "identity": {"id": "steam", "name": "Steam"},
        "capabilities": {"supported": ["download", "update", "verify", "uninstall"]},
    })];
    app.game.stores_loaded = true;
    let steam = |id: u32, title: &str, key: &str| {
        json!({"id": format!("steam:{id}"), "title": title, "title_key": format!("name:{key}"),
            "source": "steam", "source_id": id.to_string(), "installed": true,
            "install_size": 38_654_705_664_u64})
    };
    let mine = json!([
        steam(1, "Celeste", "celeste"),
        steam(2, "Hades", "hades"),
        {"id": "mine", "title": "Doom", "source": "local", "installed": true},
        steam(3, "Hades", "hades"),
        steam(4, "Portal 2", "portal2"),
    ]);
    let theirs = json!([
        {"id": "steam:9", "title": "Stardew Valley", "source": "steam", "source_id": "9",
         "store": "steam", "installed": false, "install_capabilities": ["install"]},
        steam(8, "Hollow Knight", "hollow"),
    ]);
    for (host, games) in [("local", mine), ("den", theirs)] {
        let read = library::Msg::Read(host.into(), Ok(json!({"online": true, "games": games})));
        drop(app.update(Message::Library(read)));
    }
    let keys: Vec<String> = app.library.games.iter().map(|g| g.key()).collect();
    for (i, key) in keys.into_iter().enumerate() {
        let art = Ok(json!({"dataUrl": cover(i as u8)}));
        drop(app.update(Message::Library(library::Msg::Cover(key, art))));
    }
    drop(app.update(Message::Input(InputMode::Controller)));
    app
}

fn page(id: &str) -> App {
    let mut app = library_app();
    drop(app.update(Message::Library(library::Msg::Open(id.into()))));
    app
}

/// The sheet of `app` has slid all the way in.
fn arrived(mut app: App) -> App {
    let later = std::time::Instant::now() + std::time::Duration::from_secs(5);
    for at in [later, later + std::time::Duration::from_secs(5)] {
        drop(app.update_at(Message::Game(game::Msg::Frame(at)), None));
    }
    app
}

fn on_panel() -> App {
    let mut app = page("local:steam:1");
    nav(&mut app, "menu");
    press(&mut app, "panel:tab:maintenance");
    app.focus.focus("panel:act:uninstall");
    arrived(app)
}

fn uninstall() -> App {
    let mut app = on_panel();
    press(&mut app, "panel:act:uninstall");
    assert_eq!(app.route.modal, "uninstall-game");
    // The press was the mouse's; the pad shows the first focus.
    drop(app.update(Message::Input(InputMode::Controller)));
    app
}

/// A host's question, which keeps the icon of its look.
fn host_question() -> App {
    use crate::state::asks::{Then::Listed, testing};
    use crate::views::dialogs::question::Msg;
    let mut app = page("local:steam:1");
    let choices = json!([{"id": "upload", "label": "Upload first", "role": "safe", "default": true},
        {"id": "delete", "label": "Delete saves", "role": "danger"}]);
    let mut ask = testing::served("saves", Some("steam:1"), "window", choices);
    ask["game_title"] = json!("Celeste");
    ask["question"]["title"] = json!("Latest progress is not uploaded");
    app.asks.noticed(&json!({"notifications": []}));
    let Listed { epoch, .. } = app.asks.list("local", None, app.language).then else {
        unreachable!()
    };
    let (host, want) = ("local".into(), None);
    let then = Listed { host, epoch, want };
    drop(app.update(Message::Asks(Msg::Reply(then, Ok(json!({"asks": [ask]}))))));
    assert_eq!(app.route.modal, "question");
    app
}

fn download_from_cover() -> App {
    let mut app = library_app();
    let download = library::Msg::Download("den:steam:9".into());
    drop(app.update(Message::Library(download)));
    assert_eq!(app.route.modal, "download-prompt");
    app
}

fn download_from_page() -> App {
    let mut app = page("den:steam:9");
    nav(&mut app, "confirm");
    assert_eq!(app.route.modal, "download-prompt");
    app
}

fn reply(app: &mut App, op: &'static str, value: Value) {
    let event = Event::Reply(app.library.add.serial, op, Ok(value));
    drop(app.update(Message::Library(library::Msg::Add(event))));
}

fn add_first() -> App {
    let mut app = library_app();
    app.focus.focus("library-add");
    nav(&mut app, "confirm");
    reply(&mut app, "local.list", json!({}));
    assert_eq!(app.route.modal, "add-game");
    app
}

fn add_runs() -> App {
    let mut app = add_first();
    nav(&mut app, "confirm");
    let picked = json!({"path": "/games/hollow/hollow_knight"});
    reply(&mut app, "app.pick-file", picked);
    let found = json!({"kind": "elf", "platform": "native", "title": "Hollow Knight", "args": [],
        "executable": "/games/hollow/hollow_knight", "cwd": "/games/hollow", "notes": []});
    reply(&mut app, "local.inspect", json!({"inspection": found}));
    app.focus.focus("add-next");
    nav(&mut app, "confirm");
    assert_eq!(app.library.add.step, 1);
    app
}

fn add_which() -> App {
    let mut app = add_runs();
    app.focus.focus("add-next");
    nav(&mut app, "confirm");
    let games = json!([
        {"source": "igdb", "id": "1", "name": "Hollow Knight", "year": 2017,
         "platforms": ["Linux", "PC"], "cover": "one"},
        {"source": "igdb", "id": "2", "name": "Hollow Knight: Silksong", "year": 2025,
         "platforms": ["Linux", "PC"], "cover": "two"},
    ]);
    reply(&mut app, "identity.search", json!({"results": games}));
    offer(&mut app, &["cover:one", "cover:two"]);
    app
}

fn add_art() -> App {
    let mut app = add_which();
    app.focus.focus("result-0");
    nav(&mut app, "confirm");
    let art = |kind: &str, n: usize| {
        let arts: Vec<Value> = (0..n)
            .map(|i| json!({"art": format!("{kind}{i}")}))
            .collect();
        json!(arts)
    };
    let found = json!({"covers": art("c", 6), "backgrounds": art("b", 3), "logos": art("l", 2),
        "selected": {}});
    reply(&mut app, "identity.art", found);
    let keys: Vec<String> = (0..6)
        .map(|i| format!("cover:c{i}"))
        .chain((0..3).map(|i| format!("background:b{i}")))
        .chain((0..2).map(|i| format!("logo:l{i}")))
        .collect();
    offer(
        &mut app,
        &keys.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    app
}

/// Identify from About: the window stands over the game panel.
fn identify_over_panel() -> App {
    let mut app = page("local:mine");
    nav(&mut app, "menu");
    press(&mut app, "panel:tab:about");
    let mut app = arrived(app);
    let mode = crate::state::add_game::Mode::Identify;
    drop(app.update(Message::Library(library::Msg::Edit(mode))));
    assert!(app.panel.is_some() && app.route.modal == library::add::MODAL);
    let found = json!([{"source": "igdb", "id": "1", "name": "Doom", "year": 1993,
        "platforms": ["PC"], "cover": "one"}]);
    reply(&mut app, "identity.search", json!({"results": found}));
    offer(&mut app, &["cover:one"]);
    app
}

fn offer(app: &mut App, keys: &[&str]) {
    for (i, key) in keys.iter().enumerate() {
        let art = ui::cover::Art::from_data_url(&cover(i as u8 * 2));
        let event = Event::Picture(app.library.add.serial, (*key).into(), art);
        drop(app.update(Message::Library(library::Msg::Add(event))));
    }
}

fn cover_menu() -> App {
    let mut app = library_app();
    let titles = app.library.titles();
    let doom = |t: &&crate::state::titles::Title| app.library.games[t.first].title == "Doom";
    let key = titles.iter().find(doom).unwrap().key.clone();
    app.focus.focus(format!("tile:{key}"));
    drop(app.update(Message::Library(library::Msg::Context(key))));
    assert_eq!(app.route.modal, "library-context");
    app
}

fn variants() -> App {
    let mut app = page("local:steam:2");
    press(&mut app, "game:variants");
    assert!(app.game.variants_open);
    arrived(app)
}

fn copy_menu() -> App {
    let mut app = variants();
    nav(&mut app, "menu");
    assert_eq!(app.route.modal, "variant-menu");
    app
}

fn account_menu() -> App {
    let mut app = accounts::tests::bar();
    let account = json!({"state": "connected", "name": "Sam"});
    accounts::tests::reply(&mut app, StoreThen::Account("test".into()), account);
    app.focus.focus("accounts:card:test");
    nav(&mut app, "confirm");
    assert_eq!(app.route.modal, accounts::MENU);
    app
}

fn device_menu() -> App {
    let members = json!([
        {"id": "me", "name": "GamingPc", "kind": "computer", "online": true, "this": true},
        {"id": "den", "name": "Den", "kind": "computer", "online": true},
    ]);
    let group = json!({"id": "g", "name": "Home", "members": members});
    let mut app = library_app();
    drop(app.update(Message::Open(crate::app::Section::Devices)));
    let status = json!({"me": {"id": "me", "name": "GamingPc", "kind": "computer"},
        "group": group, "incoming": [], "outgoing": null, "offline": false});
    drop(app.update(Message::Devices(devices::Msg::Status(Ok(status)))));
    drop(app.update(Message::Input(InputMode::Controller)));
    app.focus.focus("device:member:den");
    nav(&mut app, "menu");
    assert_eq!(app.route.modal, "device-menu");
    app
}

/// A launch held up by a question about its progress.
fn held(id: &str, error: Value) -> App {
    let mut app = page(id);
    nav(&mut app, "confirm");
    let refused = game::Msg::Reply(GameThen::Launched(id.into()), Err(error));
    drop(app.update(Message::Game(refused)));
    let launch = app.game.launch.as_ref().unwrap();
    assert_eq!(launch.choice.as_ref().unwrap().kind, "cloud");
    app
}

/// Both sides are on a paired host, which says what it backs up.
fn conflict() -> App {
    differ("versions_diverged")
}
/// The same question after a backup failed.
fn conflict_again() -> App {
    differ("conflict_preservation_failed")
}
fn differ(reason: &str) -> App {
    let sides = ["cloud-use-remote", "cloud-use-local"];
    let question = json!({"choice": "paired_launch", "reason": reason,
        "actions": sides, "backup": sides, "account": null,
        "local": {"saved": 1_700_000_000, "bytes": 2_097_152},
        "remote": {"saved": 1_700_100_000, "bytes": 2_202_009}});
    held(
        "den:steam:8",
        json!({"code": "cloud-conflict", "message": "Refused", "choice": question}),
    )
}

fn close_steam() -> App {
    let facts = json!({"code": "mygs_progress_close_steam", "state": "failed",
        "actions": ["cloud-steam"]});
    held(
        "local:steam:1",
        json!(format!("cloud-action-required:{facts}")),
    )
}

type Open = (&'static str, fn() -> App);
const WINDOWS: [Open; 17] = [
    ("uninstall", uninstall),
    ("host-question", host_question),
    ("download-from-cover", download_from_cover),
    ("download-from-game-page", download_from_page),
    ("add-game-1-pick", add_first),
    ("add-game-2-how-it-runs", add_runs),
    ("add-game-3-which-game", add_which),
    ("add-game-4-art", add_art),
    ("identify-over-panel", identify_over_panel),
    ("menu-cover", cover_menu),
    ("menu-copy-in-variants", copy_menu),
    ("menu-account", account_menu),
    ("menu-device", device_menu),
    ("variants", variants),
    ("launch-cloud-conflict", conflict),
    ("launch-backup-failed", conflict_again),
    ("launch-close-steam", close_steam),
];

/// A window that has come to rest.
fn still(app: &App) -> image::RgbaImage {
    let mut stage = Stage::new(app.window_size).themed(app.theme());
    stage.shot(app.view(), SETTLED * 2., None);
    stage.shot(app.view(), SETTLED, None);
    ui::sweep::wait_idle();
    stage.shot(app.view(), 0., None).0
}

/// The words of the panel beside the window keep their edges, only fainter.
#[test]
fn a_window_dims_the_panel_it_opens_over_and_does_not_blur_it() {
    let edge = |app: &App| {
        let picture = still(app);
        let beside = ((WIDE.width + tokens::DIALOG_WIDE) / 2. + tokens::SPACE_5) as u32;
        let rows = tokens::WINDOW_CHROME_HEIGHT as u32 + 40..picture.height() - 40;
        let step = |x, y| picture.get_pixel(x, y)[1].abs_diff(picture.get_pixel(x + 1, y)[1]);
        let steps = rows.flat_map(|y| (beside..picture.width() - 40).map(move |x| (x, y)));
        steps.map(|(x, y)| step(x, y)).max().unwrap()
    };
    let sharp = edge(&on_panel());
    let mut adding = on_panel();
    adding.route.open_modal(library::add::MODAL, None);
    for (name, app) in [("uninstall", uninstall()), ("add game", adding)] {
        assert!(app.panel.is_some() && app.window_open(), "{name}");
        let dimmed = edge(&app);
        let part = f32::from(dimmed) / f32::from(sharp);
        assert!((0.2..0.4).contains(&part), "{name}: {dimmed} of {sharp}");
    }
}

/// The page under a panel is blurred once, and again when it shows something else: in the end it
/// is the picture that a window opened on that state shows.
#[test]
fn the_frosted_page_follows_what_changes_under_an_open_panel() {
    let same = |name: &str, mut app: App, change: fn(&mut App)| {
        let mut stage = Stage::new(app.window_size).themed(app.theme());
        for ms in [SETTLED * 2., SETTLED] {
            stage.shot(app.view(), ms, None);
        }
        change(&mut app);
        for ms in [0., 100., 200.] {
            frame(&mut app, &mut stage, ms);
        }
        let app = arrived(app);
        for ms in [1000., 2000.] {
            stage.shot(app.view(), ms, None);
        }
        ui::sweep::wait_idle();
        let (kept, fresh) = (stage.shot(app.view(), 3000., None).0, still(&app));
        let beside = (WIDE.width - tokens::GAME_PANEL_WIDTH - tokens::SPACE_10) as u32;
        let all = (0..beside).flat_map(|x| (60..kept.height() - 60).map(move |y| (x, y)));
        let other = all.filter(|(x, y)| {
            let (a, b) = (kept.get_pixel(*x, *y).0, fresh.get_pixel(*x, *y).0);
            a.iter().zip(b).any(|(a, b)| a.abs_diff(b) > 3)
        });
        let other = other.count();
        assert!(other < 100, "{name}: {other} pixels are of another page");
    };
    same("uninstalled in Maintenance", on_panel(), |app| {
        let key = "local:steam:1";
        let game = app.library.games.iter_mut().find(|g| g.key() == key);
        game.unwrap().raw["installed"] = json!(false);
    });
    // The logo of a game that has one, without the blur that would hide a second title.
    let mut late = on_panel();
    late.settings["reducedMotion"] = json!(true);
    let key = "local:steam:1";
    let game = late.library.games.iter_mut().find(|g| g.key() == key);
    game.unwrap().raw["logo"] = json!(true);
    same("a late logo with reduced motion", late, |app| {
        library::logo::show(app, "local:steam:1", crate::test_support::logo());
    });
    // The page keeps no cover sharp under Notifications, and does under the game's own panel.
    let mut listed = page("local:steam:1");
    crate::views::notifications::show(&mut listed);
    same("the panel right after Notifications", listed, |app| {
        drop(app.route.close_modal());
        nav(app, "menu");
        app.notices.leaving = false;
        assert!(app.panel.is_some());
    });
    same("settings from a cover's menu", cover_menu(), |app| {
        app.focus.focus("options");
        nav(app, "confirm");
        assert!(app.panel.is_some());
    });
    same("options of another copy", copy_menu(), |app| {
        let before = app.route.selected.clone();
        app.game.variant_menu = Some("local:steam:3".into());
        app.focus.focus("variant-menu:options");
        nav(app, "confirm");
        assert!(app.panel.is_some() && app.route.selected != before);
    });
    // The sharp cover does not keep the look of the focus it had.
    let mut shelf = library_app();
    shelf.library.shelf_view = true;
    let first = shelf.library.titles()[0].key.clone();
    shelf.focus.focus(format!("tile:{first}"));
    same("the panel from a focused Shelf cover", shelf, |app| {
        nav(app, "menu");
        assert!(app.panel.is_some());
    });
}

/// A banner that comes while the game's panel is open is as clear as on the page, takes its own
/// click, and leaves nothing behind.
#[test]
fn a_banner_over_an_open_panel_is_sharp_and_leaves_no_trace() {
    let words = |picture: &image::RgbaImage| {
        let top = (tokens::WINDOW_CHROME_HEIGHT + tokens::SPACE_5) as u32;
        image::imageops::crop_imm(picture, 40, top, 260, 24).to_image()
    };
    let saved = |app: &mut App| {
        app.notify("Saved", crate::state::banners::Severity::Info, None);
    };
    let mut app = on_panel();
    let mut stage = Stage::new(app.window_size).themed(app.theme());
    stage.shot(app.view(), SETTLED, None);
    let before = words(&stage.shot(app.view(), 0., None).0);
    saved(&mut app);
    stage.shot(app.view(), 100., None);
    let with = words(&stage.shot(app.view(), 1000., None).0);
    let mut plain = page("local:steam:1");
    saved(&mut plain);
    assert!(with == words(&still(&plain)) && with != before);

    let at = iced::Point::new(100., tokens::WINDOW_CHROME_HEIGHT + tokens::SPACE_6);
    let mut sent = stage.mouse(app.view(), true, at);
    sent.extend(stage.mouse(app.view(), false, at));
    let opens = |m: &Message| matches!(m, Message::BannerOpen(_));
    let closes = |m: &Message| matches!(m, Message::Game(game::Msg::Press(_)));
    assert!(
        sent.iter().any(opens) && !sent.iter().any(closes),
        "{sent:?}"
    );

    let id = app.banners.items[0].id.clone();
    drop(app.update(Message::BannerDismiss(id)));
    app.banner_slots = Default::default();
    stage.shot(app.view(), 2000., None);
    assert!(words(&stage.shot(app.view(), 3000., None).0) == before);
}

/// One step of a strip: a sheet moves on the app's clock, a window on its own.
fn frame(app: &mut App, stage: &mut Stage, ms: f32) -> image::RgbaImage {
    let now = crate::test_support::at(ms);
    if app.game.sliding || app.game.variants_motion.moving {
        drop(app.update_at(Message::Game(game::Msg::Frame(now)), None));
    }
    stage.shot(app.view(), ms, None).0
}

/// Frames at 0, 25, 50, 75 and 100 percent, side by side.
fn strip(path: &str, frames: &[image::RgbaImage]) {
    let (w, h) = frames[0].dimensions();
    let (w, h) = (w / 2, h / 2);
    let mut sheet = image::RgbaImage::new(w * frames.len() as u32, h);
    for (i, frame) in frames.iter().enumerate() {
        let small = image::imageops::resize(frame, w, h, image::imageops::FilterType::Triangle);
        image::imageops::replace(&mut sheet, &small, i64::from(w) * i as i64, 0);
    }
    sheet.save(path).unwrap();
}

#[test]
#[ignore = "writes PNGs to MYGS_SNAPSHOTS"]
fn window_snapshots() {
    let dir = std::env::var("MYGS_SNAPSHOTS").expect("set MYGS_SNAPSHOTS");
    std::fs::create_dir_all(&dir).unwrap();
    let shot = |app: &App, name: &str| still(app).save(format!("{dir}/{name}.png")).unwrap();
    for (name, open) in WINDOWS {
        let mut app = open();
        app.window_size = WIDE;
        shot(&app, name);
        let more = [
            "uninstall",
            "menu-cover",
            "add-game-2-how-it-runs",
            "add-game-4-art",
        ];
        if more.contains(&name) || name.starts_with("launch") {
            let mut app = open();
            app.window_size = SMALL;
            shot(&app, &format!("{name}-800x560"));
            app.window_size = WIDE;
            app.language = Language::Ar;
            shot(&app, &format!("{name}-arabic"));
        }
    }
    strips(&dir);
    buttons(&dir);
}

fn strips(dir: &str) {
    type Turn = fn(&mut App);
    type Run = (&'static str, f32, fn() -> App, Turn);
    let uninstall: Turn = |app| press(app, "panel:act:uninstall");
    let menu: Turn = |app| {
        let key = app.library.titles()[0].key.clone();
        drop(app.update(Message::Library(library::Msg::Context(key))));
    };
    let sheet: Turn = |app| {
        let at = crate::test_support::at(0.);
        let open = game::Msg::Press("game:variants".into());
        drop(app.update_at(Message::Game(open), Some(at)));
    };
    let back: Turn = |app| {
        let at = crate::test_support::at(1000.);
        let back = Message::Navigate(InputMode::Controller, "back");
        drop(app.update_at(back, Some(at)));
    };
    let runs: [Run; 3] = [
        ("window", 120., on_panel, uninstall),
        ("menu", 120., library_app, menu),
        ("variants", 260., || page("local:steam:2"), sheet),
    ];
    for (name, length, start, open) in runs {
        let mut app = start();
        app.window_size = WIDE;
        let mut stage = Stage::new(WIDE);
        for ms in [-3000., -2000.] {
            frame(&mut app, &mut stage, ms);
        }
        for (way, turn, from) in [("opens", open, 0.), ("closes", back, 1000.)] {
            turn(&mut app);
            let frames = [0., 0.25, 0.5, 0.75, 1.]
                .map(|part| frame(&mut app, &mut stage, from + part * length));
            strip(&format!("{dir}/strip-{name}-{way}.png"), &frames);
            frame(&mut app, &mut stage, from + 500.);
        }
    }
}

/// Rest, hover, focus, pressed and disabled; one row a look.
fn buttons(dir: &str) {
    use mouse::{Button::Left, Event::*};
    const CELL: Size = Size::new(190., 90.);
    const ROW: f32 = 150.;
    let looks = [
        (Some(Look::Primary), "Play"),
        (Some(Look::Secondary), "Cancel"),
        (Some(Look::Danger), "Uninstall"),
        (None, "Row"),
    ];
    let states = [
        (false, None, true),
        (false, Some(CursorEntered), true),
        (true, None, true),
        (true, Some(ButtonPressed(Left)), true),
        (false, None, false),
    ];
    let p = tokens::DARK;
    let (w, h) = (CELL.width as u32, CELL.height as u32);
    let mut sheet = image::RgbaImage::new(w * 5, h * 4);
    for (y, (look, word)) in looks.into_iter().enumerate() {
        for (x, (lit, touch, enabled)) in states.into_iter().enumerate() {
            let view = || -> Element<'static, ()> {
                let press = enabled.then_some(());
                let shown: Element<'static, ()> = if let Some(look) = look {
                    button::sized(word.into(), None, look, lit, p, press, None)
                } else {
                    let row = ui::row::Row::new(word, ui::row::End::opens("On"), lit);
                    container(row.view(p, press)).width(ROW).into()
                };
                let ground = move |_: &iced::Theme| container::background(p.bg);
                container(shown).center(Length::Fill).style(ground).into()
            };
            let mut stage = Stage::new(CELL);
            stage.shot(view(), SETTLED * 2., touch);
            stage.shot(view(), SETTLED, touch);
            let shot = stage.shot(view(), 0., touch).0;
            let place = (i64::from(w) * x as i64, i64::from(h) * y as i64);
            image::imageops::replace(&mut sheet, &shot, place.0, place.1);
        }
    }
    sheet.save(format!("{dir}/buttons.png")).unwrap();
}
