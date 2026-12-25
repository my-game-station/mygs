//! Where focus is on Downloads and Devices, asked of the scenes with a pad in hand.
use super::*;
use crate::tokens;

fn scene(name: &str) -> &'static Scene {
    let mut scenes = AREAS.iter().flat_map(|(_, scenes)| *scenes);
    scenes.find(|scene| scene.0 == name).unwrap()
}

/// The scene `name`, drawn at `size`, and where its focused control is.
fn drawn(name: &str, size: Size) -> (Room, Option<iced::Rectangle>) {
    let mut room = Room::new(&Look { size, ..PLAIN });
    scene(name).2(&mut room);
    room.app.input.mode = InputMode::Controller;
    let mut stage = Stage::new(size);
    shot(&mut stage, &mut room, &[10., 6000.], NOWHERE);
    let key = room.focused();
    let place = stage.find(room.app.view_with_accessibility(true), &key);
    (room, place)
}

/// The pages; `the_pad_never_walks_out_of_sight` walks them too.
pub const PAGES: [&str; 17] = [
    "downloads/list",
    "downloads/empty",
    "downloads/finished",
    "downloads/failed-read",
    "downloads/reading",
    "devices/group",
    "devices/alone",
    "devices/this-device",
    "devices/this-device-playing",
    "devices/other-host",
    "devices/other-host-tested",
    "devices/other-host-test-failed",
    "devices/offline-host",
    "devices/waking",
    "devices/no-wake-answer",
    "devices/phone",
    "devices/controller-test",
];

/// The scenes that press or place the focus themselves say nothing about where a page opens.
#[test]
fn every_devices_page_opens_with_its_title_in_sight() {
    let name = "gallery::focus::every_devices_page_opens_with_its_title_in_sight";
    shut_in(name, || {
        let by_hand = [
            "devices/other-host-tested",
            "devices/other-host-test-failed",
            "devices/waking",
            "devices/no-wake-answer",
        ];
        let pages = PAGES.iter().filter(|name| name.starts_with("devices/"));
        for name in pages.filter(|name| !by_hand.contains(name)) {
            let (room, place) = drawn(name, MIDDLE);
            let (key, place) = (room.focused(), place.unwrap());
            let items = room.app.items().0;
            let item = items.iter().find(|item| item.key == key).unwrap();
            // A title begins no higher than this under the tabs.
            let above = tokens::SPACE_8 + tokens::SPACE_5;
            let scrolled = item.rect.top - place.y;
            assert!(scrolled <= above, "{name}: {scrolled} px, on {key}");
        }
    });
}

#[test]
fn while_a_game_plays_the_page_opens_on_join() {
    let name = "gallery::focus::while_a_game_plays_the_page_opens_on_join";
    shut_in(name, || {
        let (room, _) = drawn("devices/this-device-playing", MIDDLE);
        assert_eq!(room.focused(), "devinfo:join");
        let (room, _) = drawn("devices/this-device", MIDDLE);
        assert_eq!(room.focused(), "devinfo:browse", "no game");
    });
}

#[test]
fn a_press_on_wake_keeps_the_focus_there() {
    shut_in(
        "gallery::focus::a_press_on_wake_keeps_the_focus_there",
        || {
            let (room, place) = drawn("devices/waking", MIDDLE);
            assert_eq!(room.focused(), "devinfo:wake");
            assert!(place.is_some());
        },
    );
}

/// Down from the tabs goes through every row and Clear, and Up comes back the same way.
/// Clear used to be a focus group of its own, between the rows of another: with rows above and
/// below it, Down from the tabs passed the running downloads and landed on Clear, and no way led
/// on from there but Up to the tabs.
#[test]
fn the_pad_reaches_every_download() {
    shut_in("gallery::focus::the_pad_reaches_every_download", || {
        for (name, rows) in [("downloads/list", 12), ("downloads/finished", 6)] {
            let (mut room, _) = drawn(name, MIDDLE);
            // No group remembers where the pad was.
            room.app.focus = Default::default();
            room.focus("nav:Downloads");
            for action in ["down", "up"] {
                let mut seen = HashSet::new();
                for _ in 0..20 {
                    // Up starts on the last row.
                    let key = room.focused();
                    seen.extend(key.rsplit_once(':').map(|(row, _)| row.to_owned()));
                    room.pad(action);
                }
                let jobs = seen.iter().filter(|key| key.starts_with("job:")).count();
                assert_eq!(jobs, rows, "{name} {action}: {seen:?}");
                assert!(seen.contains("downloads"), "{name} {action}: no Clear");
            }
            assert_eq!(room.focused(), "nav:Downloads", "{name}");
        }
    });
}

/// A pad on the bell changes its picture, as the tabs beside it do.
#[test]
fn a_pad_shows_focus_on_the_title_bar() {
    shut_in("gallery::focus::a_pad_shows_focus_on_the_title_bar", || {
        let mut room = Room::new(&PLAIN);
        room.shelf(5);
        let mut picture = |key: &str| {
            room.app.focus.focus(key);
            let mut stage = Stage::new(MIDDLE);
            let all = shot(&mut stage, &mut room, &[10., 6000.], NOWHERE).0;
            let height = tokens::WINDOW_CHROME_HEIGHT as u32;
            image::imageops::crop_imm(&all, 0, 0, 400, height).to_image()
        };
        let rest = picture("nav:Library");
        assert!(rest != picture("chrome:notifications"));
    });
}

/// The pad's boxes are laid out by hand beside the view: each lies on the control it is of.
#[test]
fn focus_boxes_lie_on_what_is_drawn() {
    shut_in("gallery::focus::focus_boxes_lie_on_what_is_drawn", || {
        let mut off = vec![];
        for (name, size) in PAGES
            .iter()
            .chain(&[
                "devices/seat-elsewhere",
                "devices/playing",
                "devices/hosting-off",
            ])
            .flat_map(|name| [(name, MIDDLE), (name, SMALL), (name, BIG)])
        {
            let mut room = Room::new(&Look { size, ..PLAIN });
            scene(name).2(&mut room);
            room.app.focus.focus("nav:Library");
            let mut stage = Stage::new(size);
            shot(&mut stage, &mut room, &[10., 6000.], NOWHERE);
            for item in room.app.items().0 {
                // The tabs, and the choices of the controller test, are placed by their order.
                let loose = ["nav:", "devices:rumble", "devices:light", "devices:players"];
                let key = item.key.as_str();
                if item.skip || loose.iter().any(|k| key.starts_with(k)) {
                    continue;
                }
                if key.starts_with("devices:trigger") {
                    continue;
                }
                let drawn = stage.find(room.app.view_with_accessibility(true), key);
                let (r, near) = (item.rect, |a: f32, b: f32| (a - b).abs() <= 2.);
                if !drawn.is_some_and(|d| {
                    near(d.x, r.left)
                        && near(d.y, r.top)
                        && near(d.width, r.width)
                        && near(d.height, r.height)
                }) {
                    off.push(format!(
                        "{name} at {}: {key} {r:?}, drawn {drawn:?}",
                        size.width
                    ));
                }
            }
        }
        assert!(
            off.is_empty(),
            "{} boxes off:\n{}",
            off.len(),
            off.join("\n")
        );
    });
}

/// The questions whose action loses something: the scene, the safe answer and the dangerous one.
const LOSE: [(&str, &str, &str); 21] = [
    (
        "settings/ask-store-action-danger",
        "settings:dialog:cancel",
        "settings:dialog:ok",
    ),
    ("dialogs/uninstall", "dialog:cancel", "dialog:confirm"),
    (
        "dialogs/uninstall-failed",
        "dialog:cancel",
        "dialog:confirm",
    ),
    (
        "dialogs/remove-from-library",
        "dialog:cancel",
        "dialog:confirm",
    ),
    ("dialogs/close-game", "dialog:cancel", "dialog:confirm"),
    (
        "dialogs/extension-launcher-danger",
        "dialog:cancel",
        "dialog:confirm",
    ),
    ("dialogs/exit-unsaved", "dialog:stay", "dialog:discard"),
    ("library/edit-reset", "reset-cancel", "reset-yes"),
    ("game/take-over-waiting", "ask:not-now", "ask:take-over"),
    (
        "game/take-over-elsewhere",
        "ask:continue-here",
        "ask:take-over",
    ),
    ("panel/saves-restore", "panel:cancel", "panel:restore"),
    (
        "panel/saves-restore-failed",
        "panel:cancel",
        "panel:restore",
    ),
    (
        "panel/reset-question",
        "panel:env:dismiss",
        "panel:env:confirm",
    ),
    (
        "settings/ask-go-offline-playing",
        "settings:dialog:cancel",
        "settings:dialog:ok",
    ),
    (
        "settings/ask-clear-keys",
        "settings:dialog:cancel",
        "settings:dialog:ok",
    ),
    (
        "settings/ask-remove-extension-data",
        "settings:dialog:cancel",
        "settings:dialog:ok",
    ),
    (
        "settings/account-sign-out",
        "accounts:keep",
        "accounts:sign-out",
    ),
    ("devices/leave", "devices:cancel", "devices:save"),
    ("devices/remove", "devices:cancel", "devices:save"),
    ("devices/remove-refused", "devices:cancel", "devices:save"),
    ("devices/close-game", "dialog:cancel", "dialog:confirm"),
];
/// Those that lose nothing: the scene, the filled answer and the plain one. That is the action
/// and the way back, but the other way round when someone else's code would run, or an older
/// version that may not read what the newer one wrote.
const KEEP: [(&str, &str, &str); 9] = [
    (
        "settings/ask-remove-recomp",
        "settings:dialog:ok",
        "settings:dialog:cancel",
    ),
    (
        "settings/ask-extension-rollback",
        "settings:dialog:cancel",
        "settings:dialog:ok",
    ),
    (
        "settings/ask-remove-extension",
        "settings:dialog:cancel",
        "settings:dialog:ok",
    ),
    (
        "settings/ask-source-not-certified",
        "settings:dialog:cancel",
        "settings:dialog:ok",
    ),
    (
        "dialogs/download-elsewhere",
        "dialog:download",
        "dialog:cancel",
    ),
    (
        "dialogs/extension-launcher",
        "dialog:confirm",
        "dialog:cancel",
    ),
    ("game/setup-question", "setup:confirm", "setup:cancel"),
    (
        "settings/ask-remove-folder",
        "settings:dialog:ok",
        "settings:dialog:cancel",
    ),
    (
        "settings/ask-remove-tool",
        "settings:dialog:ok",
        "settings:dialog:cancel",
    ),
];

#[test]
fn every_question_fills_and_focuses_the_right_answer() {
    let name = "gallery::focus::every_question_fills_and_focuses_the_right_answer";
    shut_in(name, || {
        let row =
            |(name, focus, other): (&str, _, _), loses| (name.to_owned(), (focus, other, loses));
        let lose = LOSE.map(|question| row(question, true));
        let keep = KEEP.map(|question| row(question, false));
        // What appears late never takes the focus: Export once the report is ready, the window that
        // opens after the host said what a source has installed, and Go offline after its check.
        let late = [
            ("dialogs/diagnostics", "dialog:cancel", "dialog:export"),
            (
                "settings/ask-add-extension-agreed",
                "settings:dialog:cancel",
                "settings:dialog:ok",
            ),
            (
                "settings/ask-extension-install",
                "settings:dialog:cancel",
                "settings:dialog:ok",
            ),
            (
                "settings/ask-remove-source",
                "settings:dialog:cancel",
                "settings:dialog:ok",
            ),
            (
                "settings/ask-go-offline",
                "settings:dialog:cancel",
                "settings:dialog:ok",
            ),
        ];
        let late = late.map(|(name, first, late)| (name.to_owned(), (first, late, false)));
        let work = lose.into_iter().chain(keep).chain(late).collect();
        let failed = spread(work, |name, (focus, other, loses)| {
            // The mouse shows no focus: the same answer is filled for it.
            for mode in [InputMode::Controller, InputMode::Mouse] {
                let mut room = Room::new(&PLAIN);
                scene(name).2(&mut room);
                room.app.input.mode = mode;
                assert_eq!(room.focused(), focus, "{name}");
                let mut stage = Stage::new(MIDDLE);
                let picture = shot(&mut stage, &mut room, &[10., 6000.], NOWHERE).0;
                let mut place = |key: &str| {
                    let place = stage.find(room.app.view_with_accessibility(true), key);
                    place.unwrap_or_else(|| panic!("{name}, {mode:?}: {key} is not drawn"))
                };
                let (first, second) = (place(focus), place(other));
                let at = |x: f32, y: f32| picture.get_pixel(x as u32, y as u32).0.map(i32::from);
                // Inside the button's corner, clear of its words and its icon.
                let fill = |place: iced::Rectangle| at(place.x + 6., place.y + 14.);
                let ([r, _, b, _], [red, _, blue, _]) = (fill(first), fill(second));
                assert!(
                    b > 200 && b > r + 80,
                    "{name}, {mode:?}: {focus} is not filled"
                );
                assert!(
                    red < 100 && blue < 100,
                    "{name}, {mode:?}: {other} is filled too"
                );
                // A dangerous answer has red words until it has the focus. They stand on two lines
                // in a narrow button, and over a line that says more.
                let (wide, high) = (second.width as u32, second.height as u32);
                let mut dots = (0..high).flat_map(|y| (0..wide).map(move |x| (x, y)));
                let red = dots.any(|(x, y)| {
                    let [r, g, ..] = at(second.x + x as f32, second.y + y as f32);
                    r > g + 50
                });
                assert_eq!(red, loses, "{name}, {mode:?}: {other} red");
            }
        });
        assert!(failed.is_empty(), "wrong answer first in {failed:?}");
    });
}
