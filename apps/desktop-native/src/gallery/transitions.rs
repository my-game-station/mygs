//! The motions, each as one picture of three rows. Every row has five frames, at 0, 25, 50, 75
//! and 100 percent: there, back from the end, and back from half way there.
use super::*;
use crate::app::Section;
use crate::test_support::at;

pub struct Strip {
    pub name: &'static str,
    pub vary: &'static str,
    /// How long it takes, from the token the app itself uses.
    time: Duration,
    /// The app at rest, before the motion.
    pub start: fn(&mut Room),
    out: fn(&mut Room),
    back: fn(&mut Room),
}

/// One run of the piece in a bar without a value.
const LOOP: Duration = Duration::from_millis(1300);
const PARTS: [f32; 5] = [0., 0.25, 0.5, 0.75, 1.];
/// How wide a frame is in the picture.
const FRAME: u32 = 800;

use crate::tokens::{MOTION_DRILL as DRILL, MOTION_MICRO as MICRO, MOTION_PEER as PEER};

macro_rules! strips {
    ($($name:literal $vary:literal $time:ident, $start:expr, $out:expr, $back:expr;)*) => {
        pub const STRIPS: &[Strip] = &[$(Strip {
            name: concat!("transitions/", $name),
            vary: $vary,
            time: $time,
            start: $start,
            out: $out,
            back: $back,
        }),*];
    };
}

fn back(r: &mut Room) {
    r.pad("back");
}

fn settings(r: &mut Room) {
    r.shelf(5);
    r.send(Message::Open(Section::Settings));
    r.send(Message::Input(InputMode::Controller));
    prefs::serve_all(&mut r.app);
}

/// The Library with something in the notifications, their banners gone.
fn notes(r: &mut Room) {
    r.shelf(20);
    let note = |id: &str, name: &str| super::notices::event(id, name, "g00");
    super::notices::told(
        r,
        vec![
            note("a", "Amber Tide is ready"),
            note("b", "Dust Parade is ready"),
        ],
    );
    let late = Instant::now() + Duration::from_secs(20);
    r.send(Message::Tick(late));
    r.send(Message::Tick(late + PEER));
    r.app.connection = None;
}

fn queue(r: &mut Room, order: [&str; 3]) {
    let one = |(i, id): (usize, &str)| {
        let game = ["g00", "g01", "g02"][(id.as_bytes()[0] - b'a') as usize];
        let mut job = job(id, game, "queued", 0.);
        job["order"] = json!(i);
        job
    };
    r.jobs(json!(
        order.into_iter().enumerate().map(one).collect::<Vec<_>>()
    ));
}

strips! {
    "page-next" "a" PEER, |r| r.shelf(20), |r| r.pad("next-section"), |r| r.pad("previous-section");
    "page-far" "" PEER, |r| r.shelf(20), |r| r.send(Message::Open(Section::Devices)),
        |r| r.send(Message::Open(Section::Library));
    "cover-flight" "a" DRILL, |r| {
        r.shelf(20);
        r.pads(&["down", "right"]);
    }, |r| r.pad("confirm"), back;
    "cover-flight-shelf" "" DRILL, |r| {
        // Only a cover whose game waits for something opens the page from the Shelf.
        r.boot_with(json!({"view": "shelf"}));
        r.read("local", true, vec![super::game_page::needs_dump()]);
        r.art();
        library::restore_focus(&mut r.app);
    }, |r| r.pad("confirm"), back;
    "game-panel" "a" DRILL, |r| super::game_page::page(r, title(0)), |r| r.pad("menu"), back;
    "variants" "a" DRILL, |r| {
        r.shelf(20);
        r.open("local:g02");
    }, |r| r.press("game:variants"), back;
    "dialog" "a" MICRO, |r| r.shelf(20), |r| r.pad("app-menu"), back;
    "menu" "a" MICRO, |r| r.shelf(20), |r| r.pad("library-context"), back;
    "filters" "a" PEER, |r| r.shelf(20), |r| r.pad("filters"), back;
    "dropdown" "a" MICRO, |r| {
        r.shelf(20);
        r.pad("filters");
    }, |r| r.pad("confirm"), back;
    "search" "a" PEER, |r| {
        r.shelf(20);
        r.focus("library-search");
    }, |r| r.pad("confirm"), back;
    "store-and-back" "" DRILL, |r| {
        super::settings_pages::extensions(r, vec![]);
        r.focus("settings:page:ext:store");
    }, |r| r.pad("confirm"), back;
    "settings-in" "a" DRILL, settings, |r| r.pad("confirm"), back;
    "settings-category" "a" PEER, |r| {
        settings(r);
        r.pad("confirm");
    }, |r| r.pad("next-settings"), |r| r.pad("previous-settings");
    "settings-list" "a" MICRO, |r| {
        settings(r);
        r.pad("confirm");
        r.focus("settings:row:app.language");
    }, |r| r.pad("confirm"), back;
    "switch" "a" MICRO, |r| {
        settings(r);
        r.pad("confirm");
        r.focus("settings:row:appearance.reduced_motion");
        r.focus("settings:row:appearance.sounds");
    }, |r| r.pad("left"), |r| r.pad("right");
    "tabs-focus" "a" PEER, |r| {
        r.shelf(20);
        r.focus(&Section::Library.focus_key());
    }, |r| r.pad("right"), |r| r.pad("left");
    "tile-focus" "" MICRO, |r| r.shelf(20), |r| r.pad("right"), |r| r.pad("left");
    "notifications" "a" DRILL, notes, |r| r.pad("notifications"), back;
    "toast" "a" PEER, |r| r.shelf(20), |r| {
        let note = super::notices::event("a", "Amber Tide is ready", "g00");
        super::notices::told(r, vec![note]);
    }, |r| r.send(Message::BannerDismiss("host-a".into()));
    // Nobody knows how long: a piece runs through the bar. Then its first number comes.
    "bar-runs" "a" LOOP, |r| {
        super::game_page::page(r, super::game_page::recomp_waiting());
        r.jobs(json!([super::game_page::build("g05", json!({}))]));
    }, |_| {}, |r| r.jobs(json!([super::game_page::build("g05", json!({"done": 260, "total": 400}))]));
    "queue-move" "" PEER, |r| {
        r.shelf(20);
        r.send(Message::Open(Section::Downloads));
        r.send(Message::Input(InputMode::Controller));
        queue(r, ["b", "c", "a"]);
        r.focus("job:local:a:pause");
    }, |r| r.pad("previous-settings"), |r| {
        // The host has made the first move; until then a second one is not taken.
        let acted = downloads::Msg::Reply(Jobs::Acted, Ok(json!({})));
        r.send(Message::Downloads(acted));
        queue(r, ["b", "a", "c"]);
        r.pad("next-settings");
    };
    "keyboard" "a" PEER, |r| {
        r.shelf(20);
        r.focus("library-search");
    }, |r| r.pad("confirm"), back;
    "palette" "a" MICRO, |r| r.shelf(20),
        |r| r.send(Message::Navigate(InputMode::Keyboard, "palette")), back;
    "panel-dialog" "" MICRO, |r| {
        super::game_page::page(r, title(0));
        r.pad("menu");
        r.press("panel:tab:maintenance");
        r.press("panel:act:hide");
    }, |r| r.press("panel:act:uninstall"), back;
    "launch-status" "" PEER, |r| super::game_page::page(r, title(0)), |r| r.pad("confirm"),
        |r| r.press("game:cancel");
}

impl Strip {
    pub fn draw(&self, look: &Look) -> image::RgbaImage {
        let time = self.time.as_secs_f32() * 1000.;
        let mut frames = vec![];
        for turned in [false, true] {
            let mut room = Room::new(look);
            (self.start)(&mut room);
            let mut stage = Stage::new(look.size);
            stage.theme = room.app.theme();
            for ms in [-2000., -1000.] {
                shot(&mut stage, &mut room, &[ms], NOWHERE);
            }
            let mut run = |act: fn(&mut Room), from: f32, parts: &[f32]| {
                room.clock = Some(at(from));
                act(&mut room);
                let draw = |part: &f32| {
                    room.move_to(from + part * time, *part == 1.);
                    let ms = from + part * time;
                    shot(&mut stage, &mut room, &[ms], NOWHERE).0
                };
                parts.iter().map(draw).collect::<Vec<_>>()
            };
            if turned {
                run(self.out, 0., &PARTS[..3]);
                frames.extend(run(self.back, time / 2., &PARTS));
            } else {
                frames.extend(run(self.out, 0., &PARTS));
                frames.extend(run(self.back, time + 1000., &PARTS));
            }
        }
        join(&frames)
    }
}

impl Room {
    /// The clocks that the app itself keeps, at this moment of the strip.
    fn move_to(&mut self, ms: f32, over: bool) {
        self.clock = None;
        self.frame(at(ms));
        let leaves = self.app.leaving.is_some()
            || self.app.outgoing.is_some()
            || self.app.banner_slots.animating();
        // What left is let go by the real clock, which is long before the strip's.
        if over && leaves {
            self.send(Message::Tick(at(ms)));
        }
        // The notifications leave by a timer, which nobody waits for in here.
        if over {
            self.app.notices.leaving = false;
        }
    }
}

/// The frames side by side, five in a row.
fn join(frames: &[image::RgbaImage]) -> image::RgbaImage {
    use image::imageops::{FilterType::Triangle, replace, resize};
    let (width, height) = frames[0].dimensions();
    let (w, h) = (FRAME.min(width), FRAME.min(width) * height / width);
    let gap = 8;
    let rows = frames.len().div_ceil(PARTS.len()) as u32;
    let size = (5 * (w + gap) - gap, rows * (h + gap) - gap);
    let mut all = image::RgbaImage::from_pixel(size.0, size.1, image::Rgba([255, 0, 255, 255]));
    for (i, frame) in frames.iter().enumerate() {
        let (x, y) = (i as u32 % 5 * (w + gap), i as u32 / 5 * (h + gap));
        let small = resize(frame, w, h, Triangle);
        replace(&mut all, &small, i64::from(x), i64::from(y));
    }
    all
}
