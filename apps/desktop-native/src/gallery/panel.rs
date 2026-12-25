//! The game panel: a scene for each tab, and what opens over it.
use super::game_page::{extension, page, playing_elsewhere, recomp, reply};
use super::*;
use crate::state::game_page::Then;
use crate::state::game_panel::{PanelThen, environment::Op as Env, maintenance::Op, native_saves};
use game::Msg;

pub const SCENES: &[Scene] = &[
    Scene("panel/display", "*mzh", |r| {
        tab(r, "display");
        // Not the focused row.
        r.under = Some("panel:row:display.refresh_rate");
    }),
    Scene("panel/display-end", "as", |r| end(r, "display")),
    Scene("panel/display-rail", "a", |r| {
        tab(r, "display");
        r.focus("panel:tab:display");
    }),
    // The pointer on a tab: its name stands beside the panel.
    Scene("panel/tab-name", "as", |r| {
        tab(r, "display");
        r.send(Message::Input(InputMode::Mouse));
        r.send(Message::Hover("panel:tab:maintenance".into()));
    }),
    Scene("panel/display-reading", "", |r| {
        page(r, title(0));
        r.pad("menu");
    }),
    Scene("panel/display-row", "ah", |r| {
        tab(r, "display");
        r.focus("panel:row:display.vrr");
    }),
    Scene("panel/display-changed", "ah", |r| {
        tab(r, "display");
        said(
            r,
            PanelThen::Values,
            json!({"values": {
            "display.resolution": {"value": "1920x1080", "source": "game_on_device"},
            "display.fps": {"value": 120, "source": "game_on_device"}}}),
        );
        r.focus("panel:row:display.fps");
    }),
    Scene("panel/display-list", "asz", |r| {
        tab(r, "display");
        r.focus("panel:row:display.resolution");
        r.pad("confirm");
        assert!(r.app.game.picker.is_some());
    }),
    Scene("panel/display-while-playing", "a", |r| {
        tab(r, "display");
        playing_elsewhere(r);
        r.focus("panel:row:display.resolution");
    }),
    Scene("panel/compatibility", "asz", |r| tab(r, "compatibility")),
    Scene("panel/compatibility-list", "", |r| {
        tab(r, "compatibility");
        r.focus("panel:row:compatibility.runtime");
        r.pad("confirm");
    }),
    Scene("panel/compatibility-lines", "a", |r| {
        tab(r, "compatibility");
        r.focus("panel:row:compatibility.launch_arguments");
        write(
            r,
            "compatibility.launch_arguments",
            "-windowed\n-width 1920\n-height 1080",
        );
    }),
    Scene("panel/mods", "asz", |r| tab(r, "mods")),
    Scene("panel/saves", "asz", |r| tab(r, "saves")),
    Scene("panel/saves-empty", "", |r| {
        tab(r, "saves");
        said(r, PanelThen::Backups, json!({"backups": []}));
    }),
    Scene("panel/saves-restore", "ash", |r| {
        tab(r, "saves");
        r.press("panel:backup:b1");
    }),
    Scene("panel/saves-restore-failed", "", |r| {
        tab(r, "saves");
        r.press("panel:backup:b1");
        r.press("panel:restore");
        said(r, PanelThen::Restore, json!({"ok": false, "code": "busy"}));
    }),
    Scene("panel/saves-move", "asz", |r| moving(r, "inspect")),
    Scene("panel/saves-move-running", "", |r| moving(r, "reviewing")),
    Scene("panel/saves-move-question", "ash", |r| moving(r, "ready")),
    Scene("panel/saves-move-files", "sz", |r| {
        moving(r, "ready");
        r.press("panel:native-saves:files");
    }),
    Scene("panel/saves-move-failed", "", |r| moving(r, "failed")),
    Scene("panel/source-store", "a", |r| tab(r, "source")),
    Scene("panel/source", "aszh", source),
    Scene("panel/source-list", "a", |r| field(r, "renderer")),
    Scene("panel/source-number", "", |r| field(r, "frames")),
    Scene("panel/source-text", "as", |r| field(r, "tag")),
    Scene("panel/source-path", "", |r| field(r, "pack")),
    Scene("panel/source-colour", "a", |r| field(r, "light")),
    Scene("panel/source-many", "", |r| field(r, "layers")),
    Scene("panel/source-button-question", "a", |r| field(r, "clear")),
    Scene("panel/source-secret", "", |r| field(r, "key")),
    Scene("panel/source-lines", "", |r| field(r, "lines")),
    Scene("panel/source-range", "", |r| field(r, "dead")),
    Scene("panel/maintenance", "aszh", |r| tab(r, "maintenance")),
    Scene("panel/maintenance-end", "a", |r| end(r, "maintenance")),
    Scene("panel/maintenance-uninstalling", "", |r| {
        tab(r, "maintenance");
        let mut gone = job("a", "g00", "running", 0.);
        gone["kind"] = json!("uninstall");
        r.jobs(json!([gone]));
    }),
    Scene("panel/reset-question", "ah", |r| {
        tab(r, "maintenance");
        r.press("panel:env:reset");
    }),
    Scene("panel/import", "as", |r| {
        tab(r, "maintenance");
        r.press("panel:act:import");
    }),
    Scene("panel/import-filled", "z", import_filled),
    Scene("panel/import-failed", "", |r| {
        tab(r, "maintenance");
        r.press("panel:act:import");
        r.press("panel:copy:source");
        let instance = r.app.panel.as_ref().unwrap().instance;
        let path = Ok(json!({"path": "/games/other"}));
        r.game(Msg::CopyReply(instance, "panel:copy:source", path));
        r.press("panel:copy:submit");
        let error = Err(json!({"code": "storage"}));
        r.game(Msg::CopyReply(instance, "panel:copy:submit", error));
    }),
    Scene("panel/installer", "asz", |r| installer(r, "")),
    Scene("panel/installer-disc", "", |r| installer(r, "disc")),
    Scene("panel/installer-mount-question", "a", |r| {
        installer(r, "");
        r.press("panel:env:disc");
        machine(r, Op::PickDisc, json!({"path": "/discs/lantern-bay.iso"}));
    }),
    Scene("panel/installer-unmount-question", "", |r| {
        installer(r, "disc");
        r.press("panel:env:unmount:d");
    }),
    Scene("panel/installer-running", "", |r| installer(r, "running")),
    Scene("panel/installer-choose", "sz", |r| {
        installer(r, "awaitingExecutable")
    }),
    Scene("panel/advanced", "aszm", |r| tab(r, "advanced")),
    Scene("panel/advanced-end", "a", |r| end(r, "advanced")),
    Scene("panel/advanced-wrong-line", "", |r| {
        tab(r, "advanced");
        r.focus("panel:row:compatibility.environment_variables");
        write(r, "compatibility.environment_variables", "not a pair");
        let (key, instance) = (
            "compatibility.environment_variables",
            r.app.panel.as_ref().unwrap().instance,
        );
        r.game(Msg::SaveLines(instance, key.into(), 1));
    }),
    Scene("panel/about", "aszh", |r| tab(r, "about")),
    Scene("panel/about-end", "a", |r| end(r, "about")),
    Scene("panel/about-extension", "", |r| {
        source(r);
        r.press("panel:tab:about");
    }),
    Scene("panel/about-added-by-hand", "", |r| {
        let mut game = title(4);
        game["info"] = json!({});
        page(r, game);
        r.pad("menu");
        fill(r, false);
        r.press("panel:tab:about");
    }),
    Scene("panel/long-title", "as", |r| {
        let mut game = title(0);
        game["title"] = json!(LONG);
        page(r, game);
        r.pad("menu");
        fill(r, false);
    }),
    Scene("panel/remote-game", "z", |r| {
        r.boot();
        r.read("den", true, vec![title(2)]);
        r.art();
        r.open("den:g02");
        r.pad("menu");
        fill(r, false);
    }),
    Scene("panel/layout", "asz", |r| layout(r, &[])),
    Scene("panel/layout-control", "az", |r| {
        layout(r, &["panel:editor:control:0"])
    }),
    Scene("panel/layout-action", "z", |r| {
        layout(r, &["panel:editor:control:0", "panel:editor:does"]);
    }),
    Scene("panel/layout-stick", "", |r| {
        layout(r, &["panel:editor:control:8"])
    }),
    Scene("panel/layout-saved", "", |r| {
        layout(r, &["panel:editor:saved"])
    }),
    Scene("panel/layout-template", "", |r| {
        layout(r, &["panel:editor:template"])
    }),
];

fn key_of(key: &str) -> &'static str {
    ["panel:copy:source", "panel:copy:location"]
        .into_iter()
        .find(|k| *k == key)
        .unwrap()
}

fn said(r: &mut Room, then: PanelThen, value: Value) {
    r.game(Msg::Panel(then, Ok(value)));
}

fn machine(r: &mut Room, op: Op, value: Value) {
    let epoch = r.app.panel.as_ref().unwrap().maintenance.epoch;
    said(r, PanelThen::Maintenance(epoch, op), value);
}

fn write(r: &mut Room, key: &str, text: &str) {
    use iced::widget::text_editor::{Action, Edit};
    let paste = Action::Edit(Edit::Paste(std::sync::Arc::new(text.into())));
    r.game(Msg::Edit(key.into(), paste));
}

/// What the host says of the open panel's game.
fn fill(r: &mut Room, native: bool) {
    let game = game::current(&r.app).unwrap().clone();
    let honoured = json!({"level": "supported"});
    let mut page = json!({"revision": "r0", "sections": [], "standard": {}});
    for key in [
        "display.resolution",
        "display.fps",
        "display.refresh_rate",
        "display.vrr",
        "display.hdr",
        "perf.upscaling",
        "perf.upscaler",
        "perf.low_latency",
        "perf.frame_generation",
    ] {
        page["standard"][key] = honoured.clone();
    }
    if game.source != "local" {
        page["source"] = json!({"id": game.source, "kind": "store",
            "name": crate::state::titles::source_name(&game.source)});
        page["sections"] = json!([
            {"id": "store.language", "title": "Language", "tab": "source", "surface": "panel",
                "revision": "r0", "items": [{"id": "language", "label": "Game language",
                    "kind": "choice", "value": "english", "scope": "game", "from": "default",
                    "options": [{"label": "English", "value": "english"},
                        {"label": "French", "value": "french"}]}]},
            {"id": "store.installations", "title": "Installations", "tab": "maintenance",
                "surface": "panel", "revision": "r0", "items": [
                    {"id": "copies", "kind": "rows", "label": "Installed copies",
                        "rows": [{"label": "MyGS copy 1000", "value": "Linux"}]},
                    {"id": "selected", "kind": "choice", "label": "Play from", "scope": "game",
                        "value": "a", "options": [{"value": "a", "label": "MyGS copy 1000 · Linux"},
                            {"value": "b", "label": "Other copy · Linux"}]}]}]);
    }
    let wine = |version: &str| {
        json!({"id": version, "name": format!("GE-Proton {version}"), "kind": "proton",
            "family": "ge-proton", "version": version, "path": format!("/runtimes/{version}/proton"),
            "ownership": "managed"})
    };
    let backup = |id: &str, reason: &str, at: i64, bytes: u64| json!({"id": id, "reason": reason, "created": at, "bytes": bytes});
    let platform = if native { "linux" } else { "windows" };
    for (then, value) in [
        (
            PanelThen::Definitions,
            mygs_library::settings_registry::definitions_json(),
        ),
        (PanelThen::Values, json!({"values": {}})),
        (
            PanelThen::Local,
            json!({"games": [{"gameId": game.id, "game": {"platform": platform,
            "environment_id": "env", "name": game.title}}]}),
        ),
        (PanelThen::Page, page),
        (
            PanelThen::Layouts,
            json!({"active": {}, "layouts": [{"id": "l", "name": "Left-handed"}],
            "templates": [{"id": "keyboard-and-mouse", "name": "Keyboard and mouse"},
                {"id": "gyro", "name": "Aim with motion"}]}),
        ),
        (
            PanelThen::Progress,
            json!({"location": "home", "backups": 3}),
        ),
        (
            PanelThen::Backups,
            json!({"backups": [
            backup("b1", "before_restore", 1_766_300_000, 4_194_304),
            backup("b2", "proton_change", 1_765_900_000, 4_100_000),
            backup("b3", "first_standalone", 1_764_000_000, 1_900_000)]}),
        ),
        (
            PanelThen::CloudLibrary,
            json!([{"id": "1000", "cloud_saves": true}]),
        ),
        (PanelThen::CloudPending, json!({"pending": []})),
        (
            PanelThen::RemotePad,
            json!({"values": {"input.virtual_pad": "auto"}}),
        ),
        (
            PanelThen::Environment(Env::Runners),
            json!({"runners": [wine("10-8"), wine("10-7")]}),
        ),
        (
            PanelThen::Environment(Env::Config),
            json!({"defaultRunner": "proton",
            "family": "ge-proton", "version": "latest", "customRunnerPaths": []}),
        ),
        (
            PanelThen::Environment(Env::Settings),
            json!({"runtime": null, "environmentId": "env",
            "defaultEnvironmentId": "env", "extraArgs": []}),
        ),
    ] {
        // Another device's panel asks its host for less, and for the pad.
        let own = !matches!(then, PanelThen::RemotePad);
        let either = !matches!(
            then,
            PanelThen::RemotePad
                | PanelThen::Local
                | PanelThen::Progress
                | PanelThen::Backups
                | PanelThen::Environment(_)
        );
        if either || own == (game.host_id == "local") {
            said(r, then, value);
        }
    }
    r.land();
}

/// The panel of a store's game on this tab, all its replies read.
fn tab(r: &mut Room, name: &str) {
    page(r, title(0));
    r.pad("menu");
    if name == "mods" {
        fill(r, false);
        said(r, PanelThen::Page, extension());
    } else {
        fill(r, false);
    }
    let key = format!("panel:tab:{name}");
    r.press(&key);
    let open = r.app.panel.as_ref().unwrap().tab;
    assert_eq!(
        open.key(),
        key,
        "{:?}",
        r.app.panel.as_ref().unwrap().tabs()
    );
    // From the rail to the tab's first row.
    r.focus(&key);
    r.pad("right");
}

fn end(r: &mut Room, name: &str) {
    tab(r, name);
    r.end_of("game:panel");
}

/// The page of an extension's game, whose own tab has every kind of row.
fn source(r: &mut Room) {
    page(r, recomp());
    let mut all = extension();
    let more = [
        json!({"id": "key", "kind": "secret", "label": "Access key", "scope": "game", "value": "x"}),
        json!({"id": "lines", "kind": "list", "label": "Patches", "scope": "game",
            "value": ["wide", "60fps"]}),
        json!({"id": "dead", "kind": "range", "label": "Dead zone", "scope": "game", "min": 0,
            "max": 100, "unit": "%", "value": [5, 95]}),
        json!({"id": "off", "kind": "switch", "label": "Ray tracing", "scope": "game",
            "value": false, "disabled_reason": "Needs a newer graphics card"}),
    ];
    let graphics = all["sections"].as_array_mut().unwrap().iter_mut();
    let graphics = graphics.filter(|s| s["id"] == "fx.graphics");
    for section in graphics {
        section["items"]
            .as_array_mut()
            .unwrap()
            .extend(more.clone());
    }
    reply(r, Then::Source("local:g05".into()), all.clone());
    r.pad("menu");
    said(
        r,
        PanelThen::Definitions,
        mygs_library::settings_registry::definitions_json(),
    );
    said(r, PanelThen::Values, json!({"values": {}}));
    said(r, PanelThen::Page, all);
    r.press("panel:tab:source");
    r.focus("panel:tab:source");
    r.pad("right");
}

fn field(r: &mut Room, id: &str) {
    source(r);
    r.press(&format!("panel:source:{id}"));
    let open = r.app.panel.as_ref().unwrap().field.is_some() || r.app.game.picker.is_some();
    assert!(open, "{id} opens nothing");
}

/// Moving a Steam game's saves, this far.
fn moving(r: &mut Room, state: &str) {
    use native_saves::Op::{Inspect, Preview, Status};
    tab(r, "saves");
    // The tab went to its top when it opened, not after the focus moved on.
    r.asked.clear();
    r.press("panel:native-saves:open");
    let folders = json!([{"root": "data", "relative": "AmberTide/saves"}]);
    said(
        r,
        PanelThen::NativeSaves(Inspect),
        json!({"previous": {"backend": "hybrid", "directories": folders}}),
    );
    if state == "inspect" {
        return;
    }
    r.press("panel:native-saves:review");
    said(
        r,
        PanelThen::NativeSaves(Preview),
        json!({"operationId": "o"}),
    );
    let names = ["slot1.sav", "slot2.sav", "settings.ini"];
    let summary = json!({"previous": {"backend": "hybrid"}, "target": {"backend": "standalone"},
        "copyBytes": 9_640_000, "directories": [
            {"mapping": folders[0], "files": names, "bytes": 9_640_000},
            {"mapping": folders[0], "files": names, "bytes": 1_640_000, "reuseExisting": true}]});
    said(
        r,
        PanelThen::NativeSaves(Status),
        json!({"operationId": "o", "state": state, "reviewId": "r", "summary": summary}),
    );
}

/// Run installer over Maintenance of a game added by hand.
fn installer(r: &mut Room, state: &str) {
    page(r, title(4));
    r.pad("menu");
    fill(r, false);
    r.press("panel:tab:maintenance");
    r.press("panel:act:patch");
    let session = |state: &str| {
        json!({"id": "s", "gameId": "g04", "environmentId": "env", "state": state,
            "source": "/games/setup/patch-2.exe", "runner": {"name": "GE-Proton 10-8"}})
    };
    let sessions = if state.is_empty() {
        json!([session("interrupted")])
    } else {
        json!([])
    };
    machine(r, Op::LocalList, json!({"sessions": sessions, "games": []}));
    let mounts = if state == "disc" {
        json!([{"mountId": "d", "mountPath": "/media/disc", "image": "/discs/lantern-bay.iso",
            "state": "mounted", "readonly": true, "canUnmount": true,
            "installers": ["/media/disc/setup.exe"]}])
    } else {
        json!([])
    };
    machine(r, Op::DiscList, json!({"mounts": mounts}));
    if matches!(state, "running" | "awaitingExecutable") {
        let path = "/games/setup/patch-2.exe".to_owned();
        r.game(Msg::Installer(game::maintenance::Edit::Input(
            "source", path,
        )));
        r.press("panel:env:start-installer");
        machine(r, Op::Begin, json!({"session": session("running")}));
        machine(r, Op::Session, json!({"session": session(state)}));
        r.focus("panel:env:dismiss");
    }
}

/// The controller layout, with these buttons pressed one after the other.
fn layout(r: &mut Room, keys: &[&str]) {
    tab(r, "advanced");
    r.press("panel:tab:display");
    r.press("panel:row:game.layout");
    for key in keys {
        r.press(key);
    }
    assert!(r.app.panel.as_ref().unwrap().editor.is_some());
}

#[test]
fn the_list_of_actions_opens_at_its_row() {
    super::shut_in(
        "gallery::panel::the_list_of_actions_opens_at_its_row",
        || {
            for size in [super::SMALL, super::MIDDLE] {
                let mut room = Room::new(&super::Look {
                    size,
                    ..super::PLAIN
                });
                layout(&mut room, &["panel:editor:control:0", "panel:editor:does"]);
                let mut stage = crate::test_support::Stage::new(size);
                let view = room.app.view_with_accessibility(true);
                let row = stage.find(view, "panel:editor:does").unwrap();
                let view = room.app.view_with_accessibility(true);
                let option = stage.find(view, "panel:editor:pick:0").unwrap();
                assert!(option.x >= row.x && option.x + option.width <= row.x + row.width);
                let beside = option.y >= row.y + row.height || option.y < row.y;
                assert!(beside, "{size:?}: {option:?} covers {row:?}");
            }
        },
    );
}

fn import_filled(r: &mut Room) {
    tab(r, "maintenance");
    r.press("panel:act:import");
    for key in ["panel:copy:source", "panel:copy:location"] {
        r.press(key);
        let instance = r.app.panel.as_ref().unwrap().instance;
        let path = Ok(json!({"path": "/games/other/library/Amber Tide"}));
        r.game(Msg::CopyReply(instance, key_of(key), path));
    }
}

#[test]
fn a_folder_with_its_way_back_stays_a_row_of_one_line() {
    super::shut_in(
        "gallery::panel::a_folder_with_its_way_back_stays_a_row_of_one_line",
        || {
            for size in [super::SMALL, super::MIDDLE] {
                let mut room = Room::new(&super::Look {
                    size,
                    ..super::PLAIN
                });
                import_filled(&mut room);
                let mut stage = crate::test_support::Stage::new(size);
                let mut find = |key: &str| {
                    let view = room.app.view_with_accessibility(true);
                    stage.find(view, key).unwrap()
                };
                let plain = find("panel:copy:source");
                let custom = find("panel:copy:location");
                let reset = find("panel:copy:reset");
                assert_eq!(custom.size(), plain.size());
                assert_eq!(custom.height, crate::tokens::ROW_HEIGHT);
                assert!(reset.is_within(&custom), "{reset:?} in {custom:?}");
            }
        },
    );
}
