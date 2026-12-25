//! The live overlay: its own small window over a running game.
use super::*;
use crate::overlay::{
    Msg,
    live::{Content, Failure, Session},
};

pub const SCENES: &[Scene] = &[
    Scene("overlay/open", "a", ready),
    Scene("overlay/loading", "", |r| {
        r.live = Some(live(r));
    }),
    Scene("overlay/failed", "a", |r| {
        r.live = Some(live(r));
        tell(r, Msg::Status(Ok(Some(session()))));
        let epoch = r.live.as_ref().unwrap().epoch;
        tell(r, Msg::Loaded(epoch, Err(Failure::InvalidPage)));
    }),
    Scene("overlay/row", "", |r| walk(r, &["down"])),
    Scene("overlay/row-changed", "a", |r| {
        ready(r);
        r.nav("down");
        r.nav("down");
        r.nav("right");
    }),
    Scene("overlay/middle", "a", |r| walk(r, &["down"; 9])),
    Scene("overlay/last", "", |r| walk(r, &["down"; 40])),
    Scene("overlay/list", "a", |r| walk(r, &["down", "confirm"])),
    Scene("overlay/list-last", "", |r| {
        walk(r, &["down", "confirm"]);
        for _ in 0..12 {
            r.nav("down");
        }
    }),
];

fn live(r: &Room) -> Live {
    let mut live = Live::default();
    live.language = r.app.language;
    live
}

fn session() -> Session {
    Session {
        game: "g00".into(),
        generation: json!(1),
    }
}

fn tell(r: &mut Room, msg: Msg) {
    drop(r.live.as_mut().unwrap().update(msg));
}

impl Room {
    fn nav(&mut self, action: &'static str) {
        // In Arabic the next value is at the left.
        let action = match action {
            "right" if self.arabic => "left",
            action => action,
        };
        let task = self.live.as_mut().unwrap().update(Msg::Nav(action));
        self.keep(task);
        // The highlight of an open list has faded in.
        let end = Instant::now() + Duration::from_secs(1);
        tell(self, Msg::Tick(end));
    }
}

fn ready(r: &mut Room) {
    r.live = Some(live(r));
    tell(r, Msg::Status(Ok(Some(session()))));
    let live = json!({"level": "honoured", "live": "live", "applier": "source"});
    let page = json!({"standard": {"display.resolution": live, "display.fps": live},
        "sections": [{"id": "playback", "surface": "overlay", "title": "Playback", "items": [
            {"id": "enhance", "kind": "switch", "value": true, "restart": "live",
                "label": "Enhancements"},
            {"id": "quality", "kind": "switch", "value": true, "restart": "next_launch",
                "label": "High quality"},
            {"id": "motion", "kind": "switch", "value": false, "restart": "live",
                "label": "Smooth motion"}]}]});
    let values = json!({"display.fps": {"value": 60},
        "streaming.microphone": {"value": true, "source": "game_on_device"}});
    let epoch = r.live.as_ref().unwrap().epoch;
    tell(r, Msg::Loaded(epoch, Ok(Content { page, values })));
    tell(
        r,
        Msg::Resolution("Game: 3840 × 2160 · Stream: 1920 × 1080".into()),
    );
}

fn walk(r: &mut Room, actions: &[&'static str]) {
    ready(r);
    for action in actions {
        r.nav(action);
    }
}
