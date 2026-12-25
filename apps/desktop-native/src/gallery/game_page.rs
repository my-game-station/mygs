//! A game's page: its states, its launch, Variants and the questions over it.
use super::*;
use crate::state::game_page::Then;
use game::Msg;

pub const SCENES: &[Scene] = &[
    Scene("game/page", "*mzh", |r| page(r, title(0))),
    Scene("game/page-logo", "as", |r| {
        page(r, title(0));
        r.logo("local:g00");
    }),
    Scene("game/more-focus", "h", |r| {
        page(r, title(0));
        r.focus("game:more");
    }),
    Scene("game/favorite-focus", "h", |r| {
        page(r, title(1));
        r.focus("game:favorite");
    }),
    Scene("game/back-hover", "h", |r| {
        page(r, title(0));
        r.app.focus.focus("game:back");
    }),
    Scene("game/reading", "", |r| {
        alone(r, title(0));
        r.open("local:g00");
    }),
    Scene("game/long-and-missing", "as", |r| {
        let mut game = title(4);
        game["title"] = json!(LONG);
        page(r, game);
    }),
    Scene("game/no-record", "", |r| {
        alone(r, title(0));
        r.open("local:g00");
        reply(r, Then::Record("local:g00".into()), json!({}));
    }),
    Scene("game/never-played", "", |r| {
        alone(r, title(0));
        r.open("local:g00");
        let never = json!({"total_secs": 0, "status": null, "rating": null});
        reply(r, Then::Record("local:g00".into()), never);
    }),
    Scene("game/screenshots", "asz", |r| {
        page(r, title(0));
        for i in 0..6_u8 {
            let id = format!("s{i}");
            let picture = json!({"dataUrl": wide(i)});
            reply(r, Then::Shot("local:g00".into(), id), picture);
        }
    }),
    Scene("game/status-list", "asz", |r| {
        page(r, title(0));
        r.focus("record:status");
        r.pad("confirm");
    }),
    Scene("game/rating-list", "", |r| {
        page(r, title(0));
        r.focus("record:rating");
        r.pad("confirm");
    }),
    Scene("game/not-installed", "as", |r| page(r, title(3))),
    Scene("game/not-installed-no-art", "", |r| {
        let mut game = title(3);
        game["art"] = json!(false);
        page(r, game);
    }),
    Scene("game/offline", "a", |r| {
        page(r, title(0));
        r.read("local", false, vec![]);
        r.app.connection = None;
    }),
    Scene("game/downloading", "as", |r| {
        page(r, title(3));
        r.jobs(json!([job("a", "g03", "running", 0.42)]));
    }),
    Scene("game/download-paused", "", |r| {
        page(r, title(3));
        r.jobs(json!([job("a", "g03", "paused_by_user", 0.42)]));
    }),
    Scene("game/download-queued", "", |r| {
        page(r, title(3));
        r.jobs(json!([job("a", "g03", "queued", 0.)]));
    }),
    Scene("game/download-failed", "a", |r| {
        page(r, title(3));
        let mut failed = job("a", "g03", "failed", 0.42);
        failed["status"] = json!("Not enough space on this disk");
        r.jobs(json!([failed]));
    }),
    Scene("game/download-needs-you", "", |r| {
        page(r, title(3));
        let mut waits = job("a", "g03", "needs_owner", 0.42);
        waits["phase"]["fix"] = json!("Sign in to Amazon Games again");
        r.jobs(json!([waits]));
    }),
    Scene("game/download-step", "", |r| {
        page(r, title(3));
        let mut step = job("a", "g03", "running", 0.);
        step["step"] = json!("Signing in to Amazon Games");
        r.jobs(json!([step]));
    }),
    Scene("game/update-available", "", |r| {
        let mut game = title(0);
        game["update_available"] = json!(true);
        page(r, game);
    }),
    Scene("game/updating", "", |r| {
        page(r, title(0));
        let mut update = job("a", "g00", "running", 0.7);
        update["kind"] = json!("update");
        r.jobs(json!([update]));
    }),
    Scene("game/uninstalling", "", |r| {
        page(r, title(0));
        let mut gone = job("a", "g00", "running", 0.);
        gone["kind"] = json!("uninstall");
        r.jobs(json!([gone]));
    }),
    Scene("game/uninstall-failed", "a", |r| {
        page(r, title(0));
        let line = "Uninstall it in Steam".to_owned();
        r.app.game.uninstall_error.insert("local:g00".into(), line);
    }),
    Scene("game/save-upload", "s", |r| {
        page(r, title(0));
        let mut upload = job("a", "g00", "needs_owner", 0.);
        upload["kind"] = json!("cloud_upload");
        upload["phase"]["fix"] = json!("Sign in to Steam again");
        r.jobs(json!([upload]));
    }),
    Scene("game/save-move-failed", "", |r| {
        page(r, title(0));
        let mut moved = job("a", "g00", "failed", 0.);
        moved["kind"] = json!("move");
        moved["status"] = json!("Not enough space for the saves");
        r.jobs(json!([moved]));
    }),
    Scene("game/not-ready", "", |r| {
        let mut game = title(4);
        game["launch_ready"] = json!(false);
        game["readiness_reason"] = json!("local-executable-missing");
        page(r, game);
    }),
    Scene("game/added-by-hand", "", |r| {
        page(r, title(4));
        let path = "/home/player/Games/A long folder name/with more folders/cinder-road.exe";
        let local = json!({"games": [{"gameId": "g04", "game": {"executable": path}}]});
        reply(r, Then::LocalGames, local);
    }),
    Scene("game/page-failed", "", |r| {
        page(r, title(0));
        let then = Then::Source("local:g00".into());
        r.game(Msg::Reply(then, Err(json!({"code": "storage"}))));
    }),
    // A game of an extension, with what its page adds.
    Scene("game/extension", "asz", |r| {
        page(r, recomp());
        reply(r, Then::Source("local:g05".into()), extension());
    }),
    Scene("game/needs-input", "ah", |r| page(r, needs_dump())),
    Scene("game/input-list", "as", |r| {
        let mut game = recomp();
        game["installed"] = json!(false);
        game["install_state"] = json!("needs_input");
        game["needs"] = json!("your game dump");
        game["needs_input"] = json!({"id": "dump", "label": "Game dump", "kind": "any"});
        page(r, game);
        r.press("game:choose");
    }),
    Scene("game/input-refused", "", |r| {
        let mut game = recomp();
        game["installed"] = json!(false);
        game["install_state"] = json!("needs_input");
        game["needs"] = json!("your game dump");
        game["needs_input"] = json!({"id": "dump", "label": "Game dump", "kind": "file"});
        page(r, game);
        r.press("game:choose");
        r.game(Msg::Reply(
            Then::InputSet("g05".into()),
            Err(json!({"code": "input-wrong-type", "message": "wrong"})),
        ));
    }),
    Scene("game/needs-input-elsewhere", "", |r| {
        let mut game = recomp();
        game["installed"] = json!(false);
        game["install_state"] = json!("needs_input");
        game["needs"] = json!("your game dump");
        r.boot();
        r.read("den", true, vec![game]);
        r.art();
        r.open("den:g05");
    }),
    Scene("game/setup-build", "", |r| {
        let mut game = recomp();
        game["installed"] = json!(false);
        game["install_state"] = json!("not_built");
        page(r, game);
    }),
    Scene("game/setup-rebuild", "a", |r| {
        let mut game = recomp();
        game["install_state"] = json!("stale");
        page(r, game);
    }),
    Scene("game/setup-building", "", |r| {
        let mut game = recomp();
        game["installed"] = json!(false);
        game["install_state"] = json!("not_built");
        page(r, game);
        r.jobs(json!([building("running")]));
    }),
    Scene("game/setup-failed", "", |r| {
        let mut game = recomp();
        game["installed"] = json!(false);
        game["install_state"] = json!("not_built");
        game["inputs"] = json!([{"id": "dump", "label": "Game dump", "kind": "file"}]);
        page(r, game);
        let mut failed = building("failed");
        failed["status"] = json!("The dump is not the one this port needs");
        r.jobs(json!([failed]));
    }),
    // Playing.
    Scene("game/playing-here", "a", |r| {
        page(r, title(0));
        playing(r, "local", "g00", HOST, true);
    }),
    Scene("game/playing-elsewhere", "", |r| {
        page(r, title(0));
        playing(r, "local", "g00", "Pocket Phone", false);
    }),
    Scene("game/playing-on-den", "", |r| {
        r.boot();
        r.read("den", true, vec![title(2)]);
        r.art();
        r.open("den:g02");
        playing(r, "den", "g02", "Den", false);
    }),
    Scene("game/players", "aszh", players),
    Scene("game/players-eight", "", |r| {
        players(r);
        let roster = r.app.game.roster.get_mut("local:g00").unwrap();
        roster["slots"] = json!(8);
    }),
    // The start of a game.
    Scene("game/launch-checking", "a", |r| {
        page(r, title(0));
        r.pad("confirm");
    }),
    Scene("game/launch-starting", "ash", |r| {
        launch(r, "starting_game", json!({}))
    }),
    Scene("game/launch-slow", "", |r| {
        launch(r, "signing_in", json!({"local_game_note": "slow"}));
    }),
    Scene("game/launch-offline", "", |r| {
        launch(r, "syncing_saves", json!({"local_game_offline": true}));
    }),
    Scene("game/launch-playing", "", |r| {
        launch(r, "playing", json!({}))
    }),
    Scene("game/launch-updating", "", |r| {
        launch(
            r,
            "checking",
            json!({"local_game_update": {"game": "g00", "progress": 0.4}}),
        );
    }),
    Scene("game/launch-failed", "as", |r| {
        launch(r, "starting_game", json!({}));
        r.game(Msg::Reply(
            Then::HostStatus,
            Ok(json!({"local_game_id": "g00",
            "local_game_generation": 5, "local_game_running": false,
            "local_game_error": "The game quit before it opened a window."})),
        ));
    }),
    Scene("game/launch-cloud-choice", "as", |r| {
        let issue = json!({"state": "conflict", "code": "conflict", "choice": "cloud_conflict",
            "local": {"bytes": 2_400_000, "saved": 1_766_300_000},
            "remote": {"bytes": 2_100_000, "saved": 1_766_200_000},
            "actions": ["cloud-use-local", "cloud-use-remote"]});
        refused(r, json!(format!("cloud-action-required:{issue}")));
    }),
    Scene("game/launch-cloud-unavailable", "", |r| {
        let issue = json!({"state": "unavailable", "code": "unavailable",
            "actions": ["cloud-retry", "cloud-local"]});
        refused(r, json!(format!("cloud-action-required:{issue}")));
    }),
    Scene("game/launch-update-choice", "", |r| {
        let mut game = title(1);
        game["update_size"] = json!(734_003_200);
        page(r, game);
        r.pad("confirm");
        let error = json!({"code": "update-required", "actions": ["epic-play-offline"]});
        r.game(Msg::Reply(Then::Launched("local:g01".into()), Err(error)));
    }),
    Scene("game/launch-tool-choice", "s", |r| {
        tool(r, true);
    }),
    Scene("game/launch-steam-choice", "", |r| {
        refused(r, json!({"code": "standalone-failed"}));
    }),
    // Questions over the page.
    Scene("game/tool-question", "ash", |r| {
        tool(r, true);
        r.press("game:choice:runtime-more");
    }),
    Scene("game/tool-question-details", "s", |r| {
        tool(r, false);
        r.press("game:choice:runtime-more");
        r.press("runtime:details");
    }),
    Scene("game/tool-question-download", "", |r| {
        tool(r, false);
        r.press("game:choice:runtime-more");
        r.press("runtime:find");
        let key = r.app.route.selected.clone().unwrap();
        reply(
            r,
            Then::Suggestion(key),
            json!({"release": {"kind": "proton",
            "name": "GE-Proton", "version": "10-9"}, "kind": "proton", "name": "GE-Proton",
            "version": "10-9"}),
        );
    }),
    Scene("game/take-over-waiting", "ash", |r| {
        taken(r, "game-waiting", "Gale Runner", "Pocket Phone");
    }),
    Scene("game/take-over-elsewhere", "as", |r| {
        taken(r, "game-running-elsewhere", "Amber Tide", "Pocket Phone");
    }),
    Scene("game/take-over-other-screen", "z", |r| {
        r.boot();
        r.read("den", true, vec![title(2)]);
        r.art();
        r.open("den:g02");
        r.pad("confirm");
        let error = json!({"message": "Running", "code": "game-on-other-screen", "takeOver": {
            "game": "Beacon Hollow", "device": "Pocket Phone", "watchable": true}});
        r.game(Msg::Reply(Then::Launched("den:g02".into()), Err(error)));
    }),
    Scene("game/take-over-long", "s", |r| {
        taken(r, "game-waiting", LONG, "Pocket Phone")
    }),
    Scene("game/setup-question", "ash", |r| {
        setup(r);
        r.pad("confirm");
    }),
    Scene("game/setup-needed", "", setup),
    Scene("game/setup-running", "", |r| {
        setup(r);
        r.pads(&["confirm", "confirm"]);
        let generation = r.app.game.setup.generation;
        let step = Ok(json!({"done": false, "job": "j", "progress": 0.65}));
        r.game(Msg::Setup(game::setup::Event::Step(generation, step)));
    }),
    Scene("game/setup-stopped", "", |r| {
        setup(r);
        r.pads(&["confirm", "confirm"]);
        let generation = r.app.game.setup.generation;
        let error = Err(json!({"code": "runtime-required", "message": "Setup failed"}));
        r.game(Msg::Setup(game::setup::Event::Step(generation, error)));
    }),
    Scene("game/open-question", "a", |r| {
        page(r, title(0));
        super::ask(r, "local", saves("toast_open"));
        r.app.banners.items.clear();
        r.focus("game:question");
    }),
    // Variants.
    Scene("game/variants", "*zh", variants),
    Scene("game/variants-two", "", |r| {
        r.boot();
        r.read("local", true, vec![title(2)]);
        r.read("den", true, vec![title(2)]);
        r.art();
        r.open("local:g02");
        r.press("game:variants");
    }),
    Scene("game/variants-menu", "ash", |r| {
        variants(r);
        r.pad("menu");
    }),
    Scene("game/recomp-copy", "a", |r| {
        beside(r);
        r.press("game:variants");
    }),
    Scene("game/variants-focus", "h", |r| {
        variants(r);
        r.app.game.variants_open = false;
        r.focus("game:variants");
    }),
];

/// A recomp that waits for its owner's file.
pub fn needs_dump() -> Value {
    let mut game = recomp();
    game["installed"] = json!(false);
    game["install_state"] = json!("needs_input");
    game["needs"] = json!("your game dump");
    game["needs_input"] = json!({"id": "dump", "label": "Game dump", "kind": "any",
        "help": "A dump of your own cartridge, as a z64 or n64 file.",
        "extensions": ["z64", "n64"]});
    game
}

pub fn reply(r: &mut Room, then: Then, value: Value) {
    r.game(Msg::Reply(then, Ok(value)));
}

/// This game and one more, so that the page has a way back.
fn alone(r: &mut Room, game: Value) {
    r.boot();
    r.read("local", true, vec![game, title(8)]);
    r.art();
}

/// The page of `game`, all its replies read.
pub fn page(r: &mut Room, game: Value) {
    let key = format!("local:{}", game["id"].as_str().unwrap());
    alone(r, game);
    r.open(&key);
    reply(r, Then::Record(key), record());
}

pub fn record() -> Value {
    let shot = |i: usize| json!({"id": format!("s{i}"), "at": 1_766_000_000 + i, "width": 320, "height": 180});
    json!({"total_secs": 45_300, "seeded_secs": 7_200, "last_played": 1_766_300_000,
        "status": "playing", "rating": 4, "screenshots": (0..6).map(shot).collect::<Vec<_>>()})
}

/// A made-up screenshot, wider than high.
fn wide(hue: u8) -> String {
    use base64::Engine as _;
    let picture = image::RgbaImage::from_fn(320, 180, |x, y| {
        let sky = 200 - y as u8 / 2;
        if u32::from(hue) * 20 + 60 > x.abs_diff(160) + y {
            image::Rgba([sky, sky / 2 + hue * 10, 90, 255])
        } else {
            image::Rgba([40, sky / 2, sky, 255])
        }
    });
    let mut bytes = std::io::Cursor::new(vec![]);
    picture
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let text = base64::engine::general_purpose::STANDARD.encode(bytes.into_inner());
    format!("data:image/png;base64,{text}")
}

/// A game that an extension brings.
pub fn recomp() -> Value {
    let mut game = title(5);
    game["source"] = json!("fernport");
    game["extension"] = json!("fernport");
    game["recomp"] = json!(true);
    game["source_name"] = json!("Fernport");
    game
}

/// A recomp with a picture of its own, beside the owner's other copy of the game.
fn beside(r: &mut Room) {
    let mut game = recomp();
    game["copy_name"] = json!("Fernport Unlocked");
    game["source_name"] = json!("Fernport Unlocked");
    game["extension_badge"] = json!("icon");
    game["install_state"] = json!("built");
    let mut own = title(5);
    own["id"] = json!("own");
    own["source"] = json!("local");
    r.boot();
    r.read("local", true, vec![game, own, title(8)]);
    r.art();
    let badge = r.app.library.games.iter().find(|g| g.id == "g05").cloned();
    let icon = crate::test_support::cover(120);
    r.app.game.icons.sent(&badge.unwrap(), &icon);
    r.open("local:g05");
    r.app.route.selected = Some("local:g05".into());
    r.land();
}

/// What the extension puts on its game's page and in the panel.
pub fn extension() -> Value {
    json!({"revision": "r0",
        "source": {"id": "fernport", "kind": "extension", "name": "Fernport", "roles": ["emulator"]},
        "sections": [
            {"id": "fx.hero", "surface": "hero", "items": [
                {"id": "fx.build", "kind": "button", "label": "Prepare"}]},
            {"id": "fx.trophies", "surface": "banner", "title": "Trophies", "items": [
                {"id": "trophies", "kind": "cards", "label": "Trophies", "cards": [
                    {"id": "1", "label": "First steps", "unlocked": true, "tier": "bronze"},
                    {"id": "2", "label": "Every lamp lit", "unlocked": true, "tier": "silver"},
                    {"id": "3", "label": "Low tide", "unlocked": false, "tier": "gold"},
                    {"id": "4", "label": "The long way round the northern coast without a map",
                        "unlocked": false, "tier": "platinum"}]}]},
            {"id": "fx.graphics", "surface": "panel", "tab": "source", "title": "Graphics",
                "revision": "0000000000000001", "items": [
                {"id": "renderer", "label": "Renderer", "kind": "choice", "scope": "game",
                    "options": [{"label": "Vulkan", "value": "vulkan"},
                        {"label": "Software", "value": "software"}],
                    "value": "vulkan", "from": "default"},
                {"id": "vsync", "kind": "switch", "label": "Vertical sync", "scope": "game",
                    "default": true, "value": false, "from": "game"},
                {"id": "scale", "kind": "slider", "label": "Render scale", "scope": "game",
                    "min": 50, "max": 200, "step": 10, "unit": "%", "value": 100, "from": "default"},
                {"id": "frames", "kind": "number", "label": "Frame limit", "scope": "game",
                    "min": 0, "max": 240, "value": 60, "from": "default"},
                {"id": "light", "kind": "colour", "label": "Light bar colour", "scope": "game",
                    "value": "#3366ff", "from": "game"},
                {"id": "tag", "kind": "text", "label": "Player name", "scope": "game",
                    "value": "Robin", "from": "default"},
                {"id": "pack", "kind": "path", "label": "Texture pack", "scope": "game",
                    "value": "/games/packs/coast", "from": "default"},
                {"id": "layers", "kind": "multi", "label": "Overlays", "scope": "game",
                    "options": [{"label": "Map", "value": "map"}, {"label": "Clock", "value": "clock"}],
                    "value": ["map"], "from": "default"},
                {"id": "note", "kind": "info", "label": "Shaders", "text": "412 built"},
                {"id": "clear", "kind": "button", "label": "Clear shaders",
                    "confirm": "Clear every shader?"}]},
            {"id": "fx.cheats", "surface": "panel", "tab": "source", "title": "Cheats",
                "revision": "0000000000000001", "items": [
                {"id": "cheats", "kind": "toggle_list", "label": "Cheats", "scope": "game",
                    "entries": [{"id": "inf", "label": "Infinite lamp oil"},
                        {"id": "moon", "label": "Moon jump"}], "value": ["inf"]}]},
            {"id": "mygs.mods", "surface": "panel", "tab": "mods", "title": "Mods",
                "revision": "0000000000000001", "items": [
                {"id": "mygs.mods", "kind": "toggle_list", "label": "Mods", "orderable": true,
                    "entries": [{"id": "a", "label": "Clearer water"},
                        {"id": "b", "label": "Longer nights"},
                        {"id": "c", "label": "A very long name for a mod that changes the colour of every single boat"}],
                    "value": ["a", "c"]}]},
            {"id": "fx.content", "surface": "panel", "tab": "about", "title": "Additional content",
                "items": [{"id": "content", "kind": "rows",
                    "rows": [{"label": "Harbor suit", "value": "Add-on"}]}]}]})
}

fn building(state: &str) -> Value {
    let mut job = build("g05", json!({"done": 120, "total": 400}));
    job["phase"]["state"] = json!(state);
    job
}

pub fn recomp_waiting() -> Value {
    let mut game = recomp();
    game["installed"] = json!(false);
    game["install_state"] = json!("not_built");
    game
}

/// The setup of the game `id` runs.
pub fn build(id: &str, progress: Value) -> Value {
    json!({"id": "build", "category": "game", "kind": "extension", "store": "fernport",
        "game_id": id, "title": "Clockwork Fen", "phase": {"state": "running"}, "updated": 1,
        "stage": {"word": "Recompiling", "unit": "files"}, "progress": progress,
        "extension": {"game": id, "item": "build", "label": "Set up"}})
}

fn playing(r: &mut Room, host: &str, game: &str, device: &str, yours: bool) {
    r.library(LibraryMsg::NowPlaying(
        json!({"playing": [{"hostId": host, "gameId": game,
        "device": device, "deviceId": "d", "yours": yours, "state": "playing"}]}),
    ));
    let focus = if yours { "game:close" } else { "game:play" };
    r.focus(focus);
}

pub fn playing_elsewhere(r: &mut Room) {
    playing(r, "local", "g00", "Pocket Phone", false);
}

fn players(r: &mut Room) {
    page(r, title(0));
    playing(r, "local", "g00", "Pocket Phone", false);
    let roster = json!({"instance": "i", "state": "running", "screen": "Pocket Phone",
        "screen_yours": false, "slots": 4, "players": [
            {"player": 1, "family": "xbox", "yours": true},
            {"player": 2, "family": "dualsense", "device": "Pocket Phone"}]});
    r.app.game.roster.insert("local:g00".into(), roster);
}

/// Play was pressed; the host is at `stage`.
pub fn launch(r: &mut Room, stage: &str, over: Value) {
    page(r, title(0));
    r.pad("confirm");
    let started = json!({"ok": true, "phase": "preparing", "generation": 5});
    reply(r, Then::Launched("local:g00".into()), started);
    let mut status = json!({"local_game_id": "g00", "local_game_generation": 5,
        "local_game_running": true, "local_game_stage": stage, "local_game_stages":
            ["checking", "starting_steam", "signing_in", "syncing_saves", "starting_game", "playing"]});
    for (key, value) in over.as_object().into_iter().flatten() {
        status[key] = value.clone();
    }
    reply(r, Then::HostStatus, status);
}

fn refused(r: &mut Room, error: Value) {
    page(r, title(0));
    r.pad("confirm");
    r.game(Msg::Reply(Then::Launched("local:g00".into()), Err(error)));
}

/// The compatibility tool ended; with `another`, a version to try is installed.
fn tool(r: &mut Room, another: bool) {
    let id = "a".repeat(64);
    let mut game = title(0);
    game["id"] = json!(id);
    page(r, game);
    r.pad("confirm");
    let version = |id: &str, version: &str| json!({"id": id, "name": "GE-Proton", "family": "ge-proton", "version": version});
    let issue = json!({"gameId": id, "failed": version("ge-10-8", "10-8"),
        "alternative": another.then(|| version("ge-10-7", "10-7")),
        "observedFailure": "process-exit"});
    let error = json!(format!("runtime-attempt-failed:{issue}"));
    r.game(Msg::Reply(
        Then::Launched(format!("local:{id}")),
        Err(error),
    ));
}

fn taken(r: &mut Room, code: &str, game: &str, device: &str) {
    page(r, title(0));
    r.pad("confirm");
    let error = json!({"message": "Running", "code": code,
        "takeOver": {"game": game, "device": device}});
    r.game(Msg::Reply(Then::Launched("local:g00".into()), Err(error)));
    assert!(r.app.game.ask.is_some());
}

fn setup(r: &mut Room) {
    page(r, title(0));
    reply(
        r,
        Then::Check("g00".into()),
        json!({"setup": {"actionable": true, "steps": [
        {"kind": "support", "store": "steam", "label": "Set up Steam support", "size": 734_003_200},
        {"kind": "sign_in", "store": "steam", "label": "Sign in to Steam"}]}}),
    );
}

/// A game with a copy in every state.
fn variants(r: &mut Room) {
    r.boot();
    let copy = |id: &str, source: &str, over: Value| {
        let mut game = title(2);
        game["id"] = json!(id);
        game["source"] = json!(source);
        game["source_id"] = json!(id);
        for (key, value) in over.as_object().into_iter().flatten() {
            game[key] = value.clone();
        }
        game
    };
    r.read(
        "local",
        true,
        vec![
            copy("v1", "steam", json!({})),
            copy(
                "v2",
                "gog",
                json!({"installed": false, "edition": "Definitive Edition"}),
            ),
            copy("v3", "epicgames", json!({"installed": false})),
            copy(
                "v4",
                "steam",
                json!({"variant_kind": "demo", "installed": false}),
            ),
        ],
    );
    r.read(
        "den",
        true,
        vec![
            copy("v5", "steam", json!({})),
            copy(
                "v6",
                "gog",
                json!({"installed": false, "store": "gog",
            "install_capabilities": ["install"]}),
            ),
        ],
    );
    r.read(
        "attic",
        true,
        vec![copy("v7", "steam", json!({"platform": "linux"}))],
    );
    r.read("attic", false, vec![]);
    let mut running = job("a", "g01", "running", 0.42);
    running["game_id"] = json!("epic:v3");
    r.jobs(json!([running]));
    r.art();
    r.open("local:v1");
    r.press("game:variants");
    assert!(r.app.game.variants_open);
}

/// The host's question about saves that were not uploaded.
pub fn saves(present: &str) -> Value {
    let choices = json!([{"id": "upload", "label": "Upload first", "role": "safe", "default": true},
        {"id": "delete", "label": "Delete saves", "role": "danger"}]);
    let mut ask = crate::state::asks::testing::served("saves", Some("g00"), present, choices);
    ask["game_title"] = json!("Amber Tide");
    ask["question"]["title"] = json!("Latest progress is not uploaded");
    ask
}
