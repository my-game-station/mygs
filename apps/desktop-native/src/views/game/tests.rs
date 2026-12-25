use super::*;
mod panel_flows;
use crate::app::{App, Message};
use crate::views::library::Msg as LibraryMsg;

pub(super) fn app_with(games: Value) -> App {
    let mut app = App::default();
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": [], "hidden": [],
                     "receiver": {"fps": 60}, "gameOverrides": {"hades": {"play": {"fps": 120}}}},
        "profiles": [],
        "localAvailable": true,
    }))));
    let _ = app.update(Message::Library(LibraryMsg::Read(
        "local".into(),
        Ok(json!({"online": true, "games": games})),
    )));
    app
}

fn open(app: &mut App, key: &str) {
    let _ = app.update(Message::Library(LibraryMsg::Open(key.into())));
}

#[test]
fn opening_a_page_focuses_play_and_the_pad_walks_its_actions() {
    let mut app = app_with(json!([{"id": "hades", "title": "Hades", "source": "steam"}]));
    open(&mut app, "local:hades");
    assert_eq!(app.game_open.as_deref(), Some("local:hades"));
    assert_eq!(app.focus.focused.as_deref(), Some("game:play"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_eq!(app.focus.focused.as_deref(), Some("game:more"));
    // Left never lands on Back.
    let _ = app.update(Message::Navigate(InputMode::Controller, "left"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "left"));
    assert_eq!(app.focus.focused.as_deref(), Some("game:play"));
    assert_eq!(
        options(&app, "hades"),
        json!({"fps": 120}),
        "the game's own play values win"
    );
}

#[test]
fn a_launch_refused_for_a_take_over_asks_over_the_page_and_back_dismisses_it() {
    let mut app = app_with(json!([{"id": "hades", "title": "Hades", "source": "steam"}]));
    open(&mut app, "local:hades");
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert!(app.game.launch.is_some(), "Play started the strip");
    let _ = app.update(Message::Game(Msg::Reply(
        Then::Launched("local:hades".into()),
        Err(json!({"message": "Running", "code": "game-waiting",
                       "takeOver": {"game": "Celeste", "device": "TV"}})),
    )));
    assert_eq!(app.route.modal, ASK_TAKE_OVER);
    assert_eq!(
        crate::views::window::keys(&app),
        ["ask:not-now", "ask:take-over"]
    );
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("ask:not-now"),
        "destructive: Cancel first"
    );
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert!(app.route.modal.is_empty());
    assert_eq!(app.game.ask, None);
    assert_eq!(
        app.route.selected.as_deref(),
        Some("local:hades"),
        "the page stays"
    );
    assert_eq!(app.focus.focused.as_deref(), Some("game:play"));
}

#[test]
fn y_opens_the_panel_its_rows_step_and_back_closes_it_first() {
    let mut app = app_with(json!([{"id": "hades", "title": "Hades", "source": "steam"}]));
    open(&mut app, "local:hades");
    let _ = app.update(Message::Navigate(InputMode::Controller, "menu"));
    assert!(app.panel.is_some());
    assert_eq!(app.focus.focused.as_deref(), Some("panel:tab:display"));
    let _ = app.update(Message::Game(Msg::Panel(
            PanelThen::Definitions,
            Ok(json!({"definitions": [{"key": "input.virtual_pad", "label": "Virtual controller",
                "kind": "choice", "default": "auto", "scope": "game",
                "values": [{"value": "auto", "label": "Automatic"}, {"value": "xbox", "label": "Xbox"}]}]})),
        )));
    let (items, _) = layer_items(&app).unwrap();
    assert!(items.iter().any(|i| i.key == "panel:row:input.virtual_pad"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("panel:tab:compatibility")
    );
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(app.focus.focused.as_deref(), Some("panel:tab:saves"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(app.focus.focused.as_deref(), Some("panel:tab:maintenance"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert_eq!(app.panel.as_ref().unwrap().tab, Tab::Maintenance);
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert!(app.panel.is_none());
    assert_eq!(
        app.route.selected.as_deref(),
        Some("local:hades"),
        "Back closed only the panel"
    );
    assert_eq!(app.focus.focused.as_deref(), Some("game:play"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert_eq!(app.route.selected, None);
    assert_eq!(app.game_open, None);
}

#[test]
fn the_record_rows_step_status_with_left_and_right_and_the_library_follows() {
    let mut app = app_with(json!([{"id": "hades", "title": "Hades", "source": "steam"}]));
    open(&mut app, "local:hades");
    let _ = app.update(Message::Game(Msg::Reply(
        Then::Record("local:hades".into()),
        Ok(json!({"total_secs": 3600, "status": null, "rating": 2})),
    )));
    assert_eq!(
        app.library.games[0].play_secs(),
        3600.0,
        "the summary reached the Library"
    );
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(app.focus.focused.as_deref(), Some("record:status"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert!(app.game.busy, "the change went to the host");
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("record:status"),
        "Right stepped the value"
    );
    let _ = app.update(Message::Game(Msg::Reply(
        Then::Changed("local:hades".into()),
        Ok(json!({"total_secs": 3600, "status": "backlog", "rating": 2})),
    )));
    assert_eq!(app.library.games[0].play_status(), Some("backlog"));
}

#[test]
fn the_shelf_plays_with_a_and_downloads_a_game_that_is_not_installed() {
    let mut app = app_with(json!([
        {"id": "hades", "title": "Hades", "source": "steam"},
        {"id": "celeste", "title": "Celeste", "source": "steam", "installed": false, "source_id": "504230"},
    ]));
    let _ = app.update(Message::Game(Msg::Reply(
        Then::Stores,
        Ok(json!({"stores": [
            {"source": "steam", "identity": {"id": "steam", "name": "Steam"},
             "capabilities": {"supported": ["download"]}}]})),
    )));
    let hades = app
        .library
        .games
        .iter()
        .find(|g| g.id == "hades")
        .cloned()
        .unwrap();
    let celeste = app
        .library
        .games
        .iter()
        .find(|g| g.id == "celeste")
        .cloned()
        .unwrap();
    assert_eq!(main_action(&app, &hades), Some(("Play", "play")));
    assert_eq!(main_action(&app, &celeste), Some(("Download", "download")));
    app.library.shelf_view = true;
    app.focus.focus("tile:local:hades");
    app.input.mode = InputMode::Controller;
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert_eq!(
        app.route.selected.as_deref(),
        Some("local:hades"),
        "A opened the page"
    );
    assert!(app.game.launch.is_some(), "and started the game");
}

#[test]
fn plays_first_leads_with_the_chosen_variant_and_keeps_other_titles() {
    let list = vec!["local:other".to_owned(), "den:hades".to_owned()];
    let keys = vec!["local:hades".to_owned(), "den:hades".to_owned()];
    assert_eq!(
        choose_plays_first(&list, &keys, "local:hades"),
        ["local:hades", "local:other"]
    );
}

#[test]
fn switching_input_never_changes_the_game_page_layout() {
    let mut app = app_with(json!([{"id": "hades", "title": "Hades", "source": "steam"}]));
    open(&mut app, "local:hades");
    let footer_top = app.window_size.height - tokens::FOOTER_HEIGHT;
    let boxes = |app: &App| -> Vec<iced::Rectangle> {
        crate::input::layout_boxes(app.view())
            .into_iter()
            .filter(|b| b.y < footer_top)
            .collect()
    };
    let _ = app.update(Message::Input(InputMode::Mouse));
    let _ = app.update(Message::Hover("game:more".into()));
    let mouse = boxes(&app);
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_eq!(mouse, boxes(&app));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "left"));
    assert_eq!(mouse, boxes(&app));
}

#[test]
fn restore_is_explicit_cancel_returns_to_the_backup_and_success_refreshes() {
    let mut app = app_with(json!([{"id":"g","title":"G","source":"local"}]));
    open(&mut app, "local:g");
    let _ = open_panel(&mut app);
    let reply = |then, v| Message::Game(Msg::Panel(then, Ok(v)));
    let _ = app.update(reply(
        PanelThen::Backups,
        json!({"backups":[{"id":"b","created":1700000000}]}),
    ));
    let _ = app.update(Message::Game(Msg::Press(Tab::Saves.key())));
    let key = "panel:backup:b";
    let _ = app.update(Message::Game(Msg::Press(key.into())));
    assert_eq!(app.focus.focused.as_deref(), Some("panel:cancel"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert_eq!(app.focus.focused.as_deref(), Some(key));
    let _ = app.update(Message::Game(Msg::Press(key.into())));
    let _ = app.update(Message::Game(Msg::Press("panel:restore".into())));
    let panel = app.panel.as_mut().unwrap();
    assert!(panel.busy);
    panel.reply(PanelThen::Restore, Ok(json!({"ok":false})), &Value::Null);
    assert!(panel.restoring.is_some() && !panel.busy);
    let _ = app.update(Message::Game(Msg::Press("panel:restore".into())));
    let next =
        app.panel
            .as_mut()
            .unwrap()
            .reply(PanelThen::Restore, Ok(json!({"ok":true})), &Value::Null);
    assert_eq!(next[0].1, "progress.backups.list");
    assert_eq!(next[0].2, json!({"gameId":"g"}));
}

#[test]
fn download_prompt_keeps_the_selected_copy_and_back_returns_to_download() {
    let mut app = app_with(json!([]));
    app.library.profiles.push(("deck".into(), "Deck".into()));
    let row = json!({"id":"z","source":"steam","title":"Deck only","store":"steam","source_id":"700","installed":false,"install_capabilities":["install"]});
    let _ = app.update(Message::Library(LibraryMsg::Read(
        "deck".into(),
        Ok(json!({"games":[row],"online":true})),
    )));
    open(&mut app, "deck:z");
    let nav = |action| Message::Navigate(InputMode::Controller, action);
    assert_eq!(app.focus.focused.as_deref(), Some("game:download"));
    let _ = app.update(nav("confirm"));
    assert_eq!(app.focus.focused.as_deref(), Some("dialog:download"));
    assert_eq!(
        app.dialogs
            .open
            .as_ref()
            .unwrap()
            .view("generic", false)
            .choices
            .into_iter()
            .map(|c| c.label)
            .collect::<Vec<_>>(),
        ["Cancel", "Download"]
    );
    let _ = app.update(nav("back"));
    assert!(app.game.ask.is_none());
    assert_eq!(app.focus.focused.as_deref(), Some("game:download"));
    let _ = app.update(nav("confirm"));
    let _ = app.update(nav("confirm"));
    assert!(app.game.ask.is_none() && app.route.modal.is_empty());
}

#[test]
fn setup_confirm_cancel_progress_recheck_and_play() {
    use setup::Event;
    let mut app =
        app_with(json!([{"id":"g","source":"steam","title":"Game","launch_ready":false}]));
    open(&mut app, "local:g");
    let plan = json!({"setup":{"actionable":true,"steps":[{"kind":"support","store":"steam","label":"Set up Steam support"}]}});
    let _ = app.update(Message::Game(Msg::Reply(Then::Check("g".into()), Ok(plan))));
    assert_eq!(
        app.game.hero(current(&app).unwrap(), 1)[0],
        Hero::Play {
            label: "Set up and play",
            enabled: true,
            loading: false
        }
    );
    let nav = |action| Message::Navigate(InputMode::Controller, action);
    let _ = app.update(nav("confirm"));
    assert_eq!(app.focus.focused.as_deref(), Some("setup:confirm"));
    assert_eq!(app.game.setup.phase, Phase::Confirm);
    assert_eq!(
        crate::views::window::keys(&app),
        ["setup:cancel", "setup:confirm"]
    );
    let _ = app.update(nav("back"));
    assert_eq!(app.game.setup.phase, Phase::Idle);
    assert!(app.game.launch.is_none());
    let _ = app.update(nav("confirm"));
    let _ = app.update(nav("confirm"));
    let generation = app.game.setup.generation;
    assert_eq!(app.game.setup.phase, Phase::Running);
    let step = |v| Message::Game(Msg::Setup(Event::Step(generation, Ok(v))));
    let _ = app.update(step(json!({"done":false,"job":"j","progress":0.65})));
    assert_eq!(app.game.setup.progress, Some(0.65));
    assert_eq!(app.game.setup.payload().unwrap()["job"], "j");
    let _ = app.update(step(json!({"done":true})));
    assert_eq!(app.game.setup.phase, Phase::Checking);
    let _ = app.update(Message::Game(Msg::Setup(Event::Checked(
        generation,
        Ok(json!({"ready":true,"setup":null})),
    ))));
    assert!(app.game.setup.steps.is_empty() && app.game.launch.is_some());
}
#[test]
fn failed_or_cancelled_setup_never_launches_on_a_late_reply() {
    for cancel in [true, false] {
        let mut app = app_with(json!([{"id":"g","source":"steam","title":"Game"}]));
        open(&mut app, "local:g");
        app.game.setup.check(
            "g",
            &json!({"setup":{"actionable":true,"steps":[{"kind":"support","store":"steam"}]}}),
        );
        let _ = play(&mut app, None);
        let _ = press(&mut app, "setup:confirm");
        let generation = app.game.setup.generation;
        if cancel {
            let _ = press(&mut app, "game:cancel");
        } else {
            let _ = setup::update(
                &mut app,
                setup::Event::Step(
                    generation,
                    Err(json!({"code":"runtime-required","message":"Setup failed"})),
                ),
            );
            assert_eq!(app.game.setup.error.as_deref(), Some("Setup failed"));
        }
        let _ = setup::update(
            &mut app,
            setup::Event::Step(generation, Ok(json!({"done":true}))),
        );
        assert_eq!(app.game.setup.phase, Phase::Idle);
        assert!(app.game.launch.is_none())
    }
}

#[test]
fn sheet_uses_the_drill_curve_and_returns_focus_before_the_outro() {
    let mut app = app_with(json!([{"id":"g","title":"G","source":"local"}]));
    open(&mut app, "local:g");
    let now = iced::time::Instant::now();
    app.motion_input = Some(now);
    let _ = open_panel(&mut app);
    let duration = tokens::MOTION_DRILL;
    for n in 0..=4 {
        let t = n as f32 / 4.;
        slide::frame(&mut app, now + duration.mul_f32(t));
        assert!((app.game.slide.value - ui::motion::ease(t)).abs() < 0.0001)
    }
    assert!(close_layer(&mut app));
    assert_eq!(app.focus.focused.as_deref(), Some("game:play"));
    assert!(app.game.leaving_panel.is_some());
    slide::frame(&mut app, now + duration);
    slide::frame(&mut app, now + duration * 2);
    assert!(app.game.leaving_panel.is_none());
    assert_eq!(app.game.slide.value, 0.);
    app.settings["reducedMotion"] = json!(true);
    let _ = open_panel(&mut app);
    assert!(!app.game.sliding);
    assert_eq!(app.game.slide.value, 1.);
}

#[test]
fn paired_uninstalled_copy_survives_grouping_and_download_targets_its_host() {
    let mut app = app_with(
        json!([{"id":"local-copy","title":"Shared","title_key":"name:shared","source":"steam","source_id":"42","installed":true}]),
    );
    app.library.profiles.push(("deck".into(), "Deck".into()));
    let _=app.update(Message::Library(LibraryMsg::Read("deck".into(),Ok(json!({
        "online":true,"games":[{"id":"remote-copy","title":"Shared","title_key":"name:shared","source":"steam","store":"steam","source_id":"42","installed":false,"install_capabilities":["install"]}]
    })))));
    let titles = crate::views::library::shelf(&app);
    assert_eq!(titles.len(), 1);
    let copies = &titles[0].variants;
    assert_eq!(copies.len(), 2);
    assert!(
        copies
            .iter()
            .map(|i| &app.library.games[*i])
            .any(|g| g.key() == "deck:remote-copy" && !g.installed())
    );
    open(&mut app, &titles[0].key);
    assert_eq!(current(&app).unwrap().key(), "local:local-copy");
    assert!(app.items().0.iter().any(|i| i.key == "game:variants"));
    let nav = |action| Message::Navigate(InputMode::Controller, action);
    let _ = app.update(nav("right"));
    let _ = app.update(nav("confirm"));
    assert!(app.game.variants_open);
    let _ = app.update(nav("down"));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("variant:download:deck:remote-copy")
    );
    GAME_CALLS.with_borrow_mut(Vec::clear);
    let _ = app.update(nav("confirm"));
    assert_eq!(
        app.dialogs
            .open
            .as_ref()
            .unwrap()
            .view("generic", false)
            .title,
        "Download on Deck?"
    );
    assert!(!GAME_CALLS.with_borrow(|calls| calls.iter().any(|(op, _)| *op == "store.install")));
    let _ = app.update(nav("confirm"));
    GAME_CALLS.with_borrow(|calls| {
        assert!(calls.contains(&(
            "store.install",
            json!({"hostId":"deck","store":"steam","game":"42"})
        )))
    });
}

#[test]
fn panel_reveal_can_reverse_and_respects_reduced_motion() {
    let mut app = app_with(json!([{"id":"a","title":"Game","source":"local"}]));
    open(&mut app, "local:a");
    let _ = open_panel(&mut app);
    let panel = app.panel.as_mut().unwrap();
    let start = iced::time::Instant::now();
    let middle = start + tokens::MOTION_PEER / 2;
    let _ = panel_actions::reveal(panel, 120., false, start);
    let _ = panel_actions::frame(panel, middle);
    assert!(panel.offset > 0. && panel.offset < 120.);
    let _ = panel_actions::reveal(panel, 0., false, middle);
    let _ = panel_actions::frame(panel, middle + tokens::MOTION_PEER);
    assert_eq!(panel.offset, 0.);
    assert!(panel.reveal.is_none());
    let _ = panel_actions::reveal(panel, 120., true, start);
    assert_eq!(panel.offset, 120.);
    assert!(panel.reveal.is_none());
}

#[test]
fn variant_menu_marks_the_title_and_restores_its_copy() {
    let mut app = app_with(json!([
        {"id":"one","title":"Game","title_key":"name:game","source":"steam","installed":true},
        {"id":"two","title":"Game Enhanced","title_key":"name:game","source":"steam","installed":true}
    ]));
    open(&mut app, "local:one");
    app.game.variants_open = true;
    app.focus.focus("variant:select:local:two");
    let _ = variants::menu(&mut app);
    let _ = variants::menu_action(&mut app, "variant-menu:favorite");
    let title = title_of(&app, "local:two").unwrap();
    assert!(app.library.marked(&title, Mark::Favorite));
    assert!(app.game.variant_menu.is_some());
    variants::close_menu(&mut app);
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("variant:select:local:two")
    );
}

#[test]
fn a_question_about_progress_opens_on_its_way_out_and_no_first_press_answers_it() {
    let conflict = json!({"choice":"cloud_conflict","state":"conflict","code":"conflict",
        "actions":["cloud-use-remote","cloud-use-local"],"backup":["cloud-use-remote","cloud-use-local"],
        "local":{"bytes":1},"remote":{"bytes":2}});
    let closing = json!({"state":"failed","code":"mygs_progress_close_steam",
        "actions":["cloud-steam"]});
    let mut again = conflict.clone();
    again["code"] = json!("conflict_preservation_failed");
    for (facts, answer, kept, failed) in [
        (conflict, "game:choice:cloud-use-remote", 1, 0),
        (again, "game:choice:cloud-use-remote", 1, 1),
        (closing, "game:choice:cloud-steam", 0, 0),
    ] {
        let ask = || {
            let mut app = app_with(json!([{"id":"g","title":"G","source":"steam"}]));
            open(&mut app, "local:g");
            let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
            let refused = json!(format!("cloud-action-required:{facts}"));
            let refused = Msg::Reply(Then::Launched("local:g".into()), Err(refused));
            let _ = app.update(Message::Game(refused));
            app
        };
        let app = ask();
        assert_eq!(app.focus.focused.as_deref(), Some("game:choice:back"));
        let words = crate::test_support::texts(app.view());
        let told = |w: &&String| *w == "The other side is backed up first";
        assert_eq!(words.iter().filter(told).count(), kept);
        let told = |w: &&String| *w == "The backup failed, so nothing was changed.";
        assert_eq!(words.iter().filter(told).count(), failed);
        for mode in [InputMode::Keyboard, InputMode::Controller] {
            let mut app = ask();
            let _ = app.update(Message::Input(InputMode::Mouse));
            let _ = app.update(Message::Hover(answer.into()));
            let _ = app.update(Message::Navigate(mode, "confirm"));
            assert!(app.game.launch.as_ref().is_some_and(|l| l.choice.is_some()));
            assert_eq!(app.focus.focused.as_deref(), Some("game:choice:back"));
            // The next one takes the way out.
            let _ = app.update(Message::Navigate(mode, "confirm"));
            assert!(app.game.launch.is_none());
        }
    }
}

#[test]
fn the_launch_bar_walks_to_the_hosts_step() {
    let mut app = app_with(json!([{"id": "fixture", "title": "Fixture"}]));
    let start = crate::state::launch::start_launch("local:fixture", None);
    let host = json!({"stages": ["checking", "signing_in", "syncing_saves", "playing"],
        "stage": "syncing_saves"});
    app.game.launch = Some(crate::state::launch::advance(&start, &host));
    let mut shown = || {
        let _ = app.update(Message::Game(Msg::Walk));
        app.game.launch.as_ref().unwrap().shown
    };
    let shown = [shown(), shown(), shown()];
    assert_eq!(shown, ["signing_in", "syncing_saves", "syncing_saves"]);
}

#[test]
fn late_release_replaces_only_the_untouched_find_button() {
    for (before, after) in [
        ("runtime:find", "runtime:download"),
        ("runtime:back", "runtime:back"),
        ("runtime:details", "runtime:details"),
    ] {
        let mut app = app_with(json!([{"id": "fixture", "title": "Fixture"}]));
        let key = "local:fixture";
        app.game.launch = Some(crate::state::launch::start_launch(key, None));
        app.route.open_modal(recovery::RUNTIME, None);
        let _ = recovery::handle(&mut app, "runtime:find");
        assert!(app.game.busy);
        assert_eq!(recovery::action(&app).unwrap().1, "Checking releases…");
        app.focus.focus(before);
        let _ = app.update(Message::Game(Msg::Reply(
            Then::Suggestion(key.into()),
            Ok(json!({"alternative":{"kind":"proton","name":"Tool","version":"3"}})),
        )));
        assert_eq!(app.focus.focused.as_deref(), Some(after));
        assert_eq!(recovery::action(&app).unwrap().0, "download");
    }
}

#[test]
fn opening_display_skips_fixed_rows_like_directional_navigation() {
    let mut app = app_with(json!([{"id":"hades","title":"Hades","source":"steam"}]));
    open(&mut app, "local:hades");
    let _ = app.update(Message::Navigate(InputMode::Controller, "menu"));
    let defs = json!({"definitions":[
        {"key":"display.resolution","label":"Resolution","kind":"choice","scope":"game"},
        {"key":"display.fps","label":"Frame rate","kind":"choice","scope":"game"}
    ]});
    let page = json!({"sections":[],"standard":{
        "display.resolution":{"level":"fixed","values":["1600x900"]},
        "display.fps":{"level":"honoured","values":[60,120]}
    }});
    for (then, reply) in [(PanelThen::Definitions, defs), (PanelThen::Page, page)] {
        let _ = app.update(Message::Game(Msg::Panel(then, Ok(reply))));
    }
    assert_eq!(app.focus.focused.as_deref(), Some("panel:row:display.fps"));
}

#[test]
fn a_downloading_game_page_shows_its_download_and_keeps_focus_on_the_toggle() {
    let mut app = app_with(
        json!([{"id": "steam:10", "title": "Portal", "source": "steam",
        "source_id": "10", "installed": false}]),
    );
    app.game.stores = vec![json!({"source": "steam", "identity": {"id": "steam"}})];
    let jobs = |state: &str| {
        Message::Downloads(crate::views::downloads::Msg::Reply(
            crate::state::downloads::Then::Listed("local".into()),
            Ok(
                json!({"jobs": [{"id": "a", "kind": "download", "store": "steam",
                "game_id": "steam:10", "updated": 1, "order": 1, "phase": {"state": state},
                "status": "", "progress": {"fraction": 0.25}, "payload": {}}],
                "summary": {"bytes_per_second": 0, "active": 1, "free_space": null}}),
            ),
        ))
    };
    let _ = app.update(jobs("running"));
    open(&mut app, "local:steam:10");
    assert_eq!(app.focus.focused.as_deref(), Some("job:local:a:pause"));
    let game = current(&app).unwrap();
    assert!(download::status(&app, game, tokens::DARK).is_some());
    let keys: Vec<String> = download::heroes(&app, game, 1)
        .iter()
        .map(Hero::key)
        .collect();
    assert_eq!(keys[..2], ["job:local:a:pause", "job:local:a:cancel"]);
    // Pause becomes Resume in place.
    let _ = app.update(jobs("paused_by_user"));
    assert_eq!(app.focus.focused.as_deref(), Some("job:local:a:resume"));
}

#[test]
fn a_now_playing_snapshot_redraws_the_open_page_and_a_same_game_refusal_asks_nothing() {
    let mut app = app_with(json!([{"id": "hades", "title": "Hades", "source": "steam"}]));
    open(&mut app, "local:hades");
    let snapshot = |yours: bool| {
        Message::Library(LibraryMsg::NowPlaying(
            json!({"playing": [{"hostId": "local",
            "gameId": "hades", "device": "Pixel 9", "deviceId": "p9", "yours": yours,
            "state": "playing"}]}),
        ))
    };
    let _ = app.update(snapshot(false));
    let game = current(&app).unwrap().clone();
    assert!(game.running() && app.game.elsewhere(&game));
    assert!(matches!(
        app.game.hero(&game, 1)[0],
        Hero::Play {
            label: "Play here",
            ..
        }
    ));
    // A status poll from before does not take it back.
    app.library
        .apply_host_status(&json!({"local_game_running": false, "stream_game_running": false}));
    assert!(current(&app).unwrap().running());
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    let _ = app.update(Message::Game(Msg::Reply(
        Then::Launched("local:hades".into()),
        Err(json!({"message": "Running", "code": "game-on-other-screen",
                   "takeOver": {"game": "Hades", "device": "Pixel 9", "gameId": "hades", "deviceId": "p9"}})),
    )));
    assert!(
        app.route.modal.is_empty(),
        "no take-over question for the same game"
    );
    assert_eq!(app.game.ask, None);
    let _ = app.update(snapshot(true));
    let game = current(&app).unwrap().clone();
    assert!(!app.game.elsewhere(&game));
    let _ = app.update(Message::Library(LibraryMsg::NowPlaying(
        json!({"playing": []}),
    )));
    assert!(!current(&app).unwrap().running());
}

fn needs(input: Value) -> Value {
    json!([{"id": "port", "title": "Port", "source": "port", "installed": false,
        "install_state": "needs_input", "needs": input["label"], "needs_input": input}])
}

fn library(app: &mut App, games: Value) {
    let _ = app.update(Message::Library(LibraryMsg::Read(
        "local".into(),
        Ok(json!({"online": true, "games": games})),
    )));
}

fn reply(app: &mut App, then: Then, result: Result<Value, Value>) {
    let _ = app.update(Message::Game(Msg::Reply(then, result)));
}

fn picked(input: &str) -> Then {
    Then::InputPicked("port".into(), input.into())
}

/// The calls made since the last look.
fn calls() -> Vec<(&'static str, Value)> {
    GAME_CALLS.with_borrow_mut(std::mem::take)
}

fn words(app: &App) -> Vec<String> {
    crate::accessibility::tests::collect_view(app.view(), app.window_size)
        .snapshot("MyGS", "fixture", None, None, "", 1.)
        .tree
        .nodes
        .iter()
        .filter_map(|(_, n)| n.label().or(n.value()).map(str::to_owned))
        .collect()
}

const CONFIRM: Message = Message::Navigate(InputMode::Controller, "confirm");

#[test]
fn choose_picks_two_required_inputs_in_turn_and_focus_follows_the_new_state() {
    let mut app = app_with(needs(json!({"id": "dump", "label": "your game dump",
        "kind": "file", "extensions": ["iso", "7z"], "help": "The European disc."})));
    open(&mut app, "local:port");
    assert_eq!(app.focus.focused.as_deref(), Some("game:choose"));
    let shown = words(&app);
    assert!(shown.iter().any(|w| w == "Choose"), "{shown:?}");
    assert!(shown.iter().any(|w| w == "The European disc."), "{shown:?}");
    calls();
    let _ = app.update(CONFIRM);
    let _ = app.update(CONFIRM);
    assert_eq!(
        calls(),
        [(
            "app.pick-file",
            json!({"mode": "open", "extensions": ["iso", "7z"], "allFiles": "All files"})
        )],
        "one picker at a time"
    );
    reply(&mut app, picked("dump"), Ok(json!({"path": "/d/game.iso"})));
    assert_eq!(
        calls(),
        [(
            "game.input.set",
            json!({"game": "port", "input": "dump", "path": "/d/game.iso"})
        )]
    );
    let set = || Then::InputSet("port".into());
    let ok = json!({"ok": true, "state": {"id": "dump", "state": "ok"}});
    reply(&mut app, set(), Ok(ok.clone()));
    assert!(!app.game.choosing && app.game.refused.is_empty());

    library(
        &mut app,
        needs(json!({"id": "update", "label": "the update", "kind": "folder", "extensions": []})),
    );
    assert_eq!(app.focus.focused.as_deref(), Some("game:choose"));
    let _ = app.update(CONFIRM);
    assert_eq!(calls(), [("app.pick-file", json!({"mode": "folder"}))]);
    reply(&mut app, picked("update"), Ok(json!({"path": "/d/update"})));
    assert_eq!(calls()[0].1["input"], "update");
    reply(&mut app, set(), Ok(ok));
    library(
        &mut app,
        json!([{"id": "port", "title": "Port", "source": "port", "installed": true}]),
    );
    assert_eq!(app.focus.focused.as_deref(), Some("game:play"));
}

#[test]
fn a_refused_choice_says_why_and_cancel_changes_nothing() {
    let mut app = app_with(needs(
        json!({"id": "dump", "label": "your game dump", "kind": "file", "extensions": []}),
    ));
    open(&mut app, "local:port");
    let _ = app.update(CONFIRM);
    calls();
    reply(&mut app, picked("dump"), Ok(json!({"path": null})));
    assert!(calls().is_empty() && !app.game.choosing && app.game.refused.is_empty());
    assert_eq!(app.focus.focused.as_deref(), Some("game:choose"));

    let refusal = |code: &str| Err(json!({"code": code, "message": "Needs build 1.2."}));
    let generic = "Something went wrong. Try again.";
    for (result, line) in [
        (
            refusal("input-wrong-type"),
            "That file type isn't accepted here.",
        ),
        (refusal("input-wrong-copy"), "Needs build 1.2."),
        (refusal("input-not-nup"), "Needs build 1.2."),
        (refusal("input-unreadable"), "Needs build 1.2."),
        (refusal("value-invalid"), "Needs build 1.2."),
        (
            Err(json!({"code": "value-invalid", "message": "Bad path /home/me/x.iso"})),
            generic,
        ),
        (refusal("extension-unavailable"), generic),
        (
            Ok(
                json!({"ok": true, "state": {"id": "dump", "state": "missing",
                "message": "The folder does not contain main.dol."}}),
            ),
            "The folder does not contain main.dol.",
        ),
        (
            Ok(json!({"ok": true, "state": {"id": "dump", "state": "missing"}})),
            generic,
        ),
    ] {
        let _ = app.update(CONFIRM);
        assert!(app.game.choosing && app.game.refused.is_empty());
        reply(&mut app, Then::InputSet("port".into()), result);
        assert!(!app.game.choosing);
        let shown = words(&app);
        assert!(shown.iter().any(|w| w == line), "{line}: {shown:?}");
    }
}

#[test]
fn an_input_that_takes_either_asks_which_and_back_returns_to_choose() {
    let mut app = app_with(needs(
        json!({"id": "dump", "label": "your game dump", "kind": "any", "extensions": ["iso"]}),
    ));
    open(&mut app, "local:port");
    calls();
    let _ = app.update(CONFIRM);
    assert_eq!(app.focus.focused.as_deref(), Some("game:pick:0"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert_eq!(app.focus.focused.as_deref(), Some("game:choose"));
    assert!(calls().is_empty());
    let _ = app.update(CONFIRM);
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    let _ = app.update(CONFIRM);
    assert_eq!(calls(), [("app.pick-file", json!({"mode": "folder"}))]);
}

#[test]
fn another_devices_copy_offers_no_choose() {
    let mut app = app_with(json!([]));
    app.library.profiles.push(("deck".into(), "Deck".into()));
    let games = needs(
        json!({"id": "dump", "label": "your game dump", "kind": "file",
        "extensions": [], "help": "The European disc."}),
    );
    let _ = app.update(Message::Library(LibraryMsg::Read(
        "deck".into(),
        Ok(json!({"online": true, "games": games})),
    )));
    open(&mut app, "deck:port");
    assert!(!app.items().0.iter().any(|i| i.key == "game:choose"));
    assert!(!words(&app).iter().any(|w| w == "Choose"));
    calls();
    let _ = press(&mut app, "game:choose");
    assert!(calls().is_empty());
}

fn copy(state: &str, installed: bool) -> Value {
    json!([{"id": "port", "title": "Port", "source": "port", "installed": installed,
        "install_state": state}])
}

/// This host's job list with the game's setup in `phase`; `extra` replaces its fields.
fn setup_job(app: &mut App, id: &str, phase: &str, extra: Value) {
    let mut job = json!({"id": id, "kind": "extension", "store": "port", "game_id": "g",
        "category": "game", "updated": 1, "order": 1, "phase": {"state": phase}, "status": "",
        "stage": {"index": 0, "count": 1, "word": "Building"},
        "progress": {"done": 250, "total": 1000}, "payload": {},
        "extension": {"item": "build", "label": "Build", "resumable": false, "game": "port"}});
    for (key, value) in extra.as_object().unwrap() {
        job[key] = value.clone();
    }
    let _ = app.update(Message::Downloads(crate::views::downloads::Msg::Reply(
        crate::state::downloads::Then::Listed("local".into()),
        Ok(json!({"jobs": [job], "summary": {}})),
    )));
}

fn hero_keys(app: &App) -> Vec<String> {
    download::heroes(app, current(app).unwrap(), 1)
        .iter()
        .map(Hero::key)
        .collect()
}

fn asked() -> Then {
    Then::SetupAsked("port".into())
}

fn shows(app: &App, line: &str) {
    let shown = words(app);
    assert!(shown.iter().any(|w| w.contains(line)), "{line}: {shown:?}");
}

/// From the missing input to Play; `fails` first runs a setup that fails.
fn walk(fails: bool) {
    let mut app = app_with(needs(
        json!({"id": "dump", "label": "your game dump", "kind": "file", "extensions": ["iso"]}),
    ));
    open(&mut app, "local:port");
    let _ = app.update(CONFIRM);
    reply(&mut app, picked("dump"), Ok(json!({"path": "/d/a.iso"})));
    reply(
        &mut app,
        Then::InputSet("port".into()),
        Ok(json!({"ok": true, "state": {"id": "dump", "state": "ok"}})),
    );
    library(&mut app, copy("not_built", false));
    assert_eq!(app.focus.focused.as_deref(), Some("game:setup"));
    shows(&app, "Set up");
    let build = ("game.build", json!({"game": "port", "action": "build"}));
    let started = Ok(json!({"ok": true, "job": {"id": "a"}}));
    if fails {
        let _ = app.update(CONFIRM);
        reply(&mut app, asked(), started.clone());
        setup_job(&mut app, "a", "running", json!({}));
        setup_job(
            &mut app,
            "a",
            "failed",
            json!({"status": "The compiler stopped.", "updated": 2}),
        );
        shows(&app, "The compiler stopped.");
        assert_eq!(app.focus.focused.as_deref(), Some("game:setup"));
        assert!(!hero_keys(&app).contains(&"game:choose".into()));
    }
    calls();
    let _ = app.update(CONFIRM);
    let _ = app.update(CONFIRM);
    assert_eq!(calls(), [build], "one request at a time");
    reply(&mut app, asked(), started);
    setup_job(&mut app, "b", "running", json!({"updated": 3}));
    assert_eq!(hero_keys(&app)[0], "job:local:b:cancel");
    assert!(!hero_keys(&app).contains(&"game:setup".into()));
    assert_eq!(app.focus.focused.as_deref(), Some("game:more"));
    shows(&app, "Building");
    shows(&app, "25%");
    // Leaving and coming back finds the host's job again.
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert!(app.route.selected.is_none());
    open(&mut app, "local:port");
    assert_eq!(hero_keys(&app)[0], "job:local:b:cancel");
    assert_eq!(app.focus.focused.as_deref(), Some("game:more"));
    setup_job(&mut app, "b", "completed", json!({"updated": 4}));
    library(&mut app, copy("built", true));
    assert_eq!(hero_keys(&app)[0], "game:play");
    assert_eq!(app.focus.focused.as_deref(), Some("game:play"));
}

#[test]
fn a_game_goes_from_its_missing_input_through_setup_to_play() {
    walk(false);
}

#[test]
fn a_failed_setup_says_why_and_runs_again_to_play() {
    walk(true);
}

#[test]
fn a_refused_setup_says_why_and_a_required_option_opens_its_page() {
    let mut app = app_with(copy("not_built", false));
    open(&mut app, "local:port");
    let generic = "Something went wrong. Try again.";
    let own = [
        ("value-invalid", "Needs your game dump"),
        ("storage", "Add a game location in Settings first."),
        (
            "storage-full",
            "The game location has not enough free space.",
        ),
        ("recomp-no-linux-build", "No Linux build program is here."),
        ("extension-unavailable", "raw"),
        (
            "recomp-required-option",
            "SDK licence is required before setup can run.",
        ),
    ];
    for (code, message) in own {
        let _ = app.update(CONFIRM);
        reply(
            &mut app,
            asked(),
            Err(json!({"code": code, "message": message})),
        );
        shows(&app, if message == "raw" { generic } else { message });
        assert_eq!(app.focus.focused.as_deref(), Some("game:setup"));
        assert_eq!(
            hero_keys(&app).contains(&"game:setup-options".into()),
            code == "recomp-required-option"
        );
    }
    reply(
        &mut app,
        Then::Source("local:port".into()),
        Ok(
            json!({"sections": [{"id": "recomp.setup", "surface": "panel", "tab": "source",
            "title": "Setup", "items": [{"id": "sdk", "kind": "switch",
                "label": "SDK licence", "scope": "game", "default": false}]}]}),
        ),
    );
    calls();
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    let _ = app.update(CONFIRM);
    assert_eq!(app.panel.as_ref().unwrap().tab, Tab::Source);
    // Opening it only reads: the owner ticks the option.
    let made = calls();
    assert!(made.iter().all(|(op, _)| *op == "layouts.list"), "{made:?}");
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert_eq!(app.focus.focused.as_deref(), Some("game:setup-options"));
    // A job that already runs is no failure.
    let _ = press(&mut app, "game:setup");
    reply(&mut app, asked(), Err(json!({"code": "job-active"})));
    assert!(app.game.refused.is_empty());
}

#[test]
fn a_setup_that_refused_an_input_offers_choose_for_it_until_it_is_chosen() {
    let mut app = app_with(copy("not_built", false));
    open(&mut app, "local:port");
    setup_job(
        &mut app,
        "a",
        "failed",
        json!({"status": "The dump belongs to another game.",
            "last_error_code": "input-invalid", "last_error_input": "dump"}),
    );
    shows(&app, "The dump belongs to another game.");
    assert_eq!(hero_keys(&app)[..2], ["game:choose", "game:setup"]);
    calls();
    let _ = press(&mut app, "game:choose");
    let _ = press(&mut app, "game:pick:0");
    assert_eq!(calls()[0].1["mode"], "open");
    reply(&mut app, picked("dump"), Ok(json!({"path": "/d/b.iso"})));
    assert_eq!(calls()[0].1["input"], "dump");
    reply(
        &mut app,
        Then::InputSet("port".into()),
        Ok(json!({"ok": true, "state": {"id": "dump", "state": "ok"}})),
    );
    assert_eq!(hero_keys(&app)[0], "game:setup");
    assert_eq!(app.focus.focused.as_deref(), Some("game:setup"));
    assert!(!words(&app).iter().any(|w| w.contains("another game")));
}

#[test]
fn a_stale_game_opens_on_rebuild_with_play_beside_it() {
    let mut app = app_with(copy("stale", true));
    open(&mut app, "local:port");
    assert_eq!(hero_keys(&app)[..2], ["game:setup", "game:play"]);
    assert_eq!(app.focus.focused.as_deref(), Some("game:setup"));
    shows(&app, "Rebuild");
    calls();
    let _ = press(&mut app, "game:setup");
    assert_eq!(
        calls(),
        [("game.build", json!({"game": "port", "action": "rebuild"}))]
    );
    reply(
        &mut app,
        asked(),
        Ok(json!({"ok": true, "job": {"id": "a"}})),
    );
    setup_job(&mut app, "a", "running", json!({}));
    assert!(!hero_keys(&app).contains(&"game:setup".into()));
    assert!(hero_keys(&app).contains(&"job:local:a:cancel".into()));
}

#[test]
fn another_devices_copy_offers_no_setup() {
    let mut app = app_with(json!([]));
    app.library.profiles.push(("deck".into(), "Deck".into()));
    for (state, installed) in [("not_built", false), ("stale", true)] {
        let _ = app.update(Message::Library(LibraryMsg::Read(
            "deck".into(),
            Ok(json!({"online": true, "games": copy(state, installed)})),
        )));
        open(&mut app, "deck:port");
        assert!(!hero_keys(&app).contains(&"game:setup".into()));
        calls();
        let _ = press(&mut app, "game:setup");
        assert!(calls().is_empty());
    }
}

#[test]
fn a_failed_setup_offers_every_listed_input_again_with_its_kind_and_filter() {
    // The library's list: a wrong file the host kept reads "ok" too.
    let dump = json!({"id": "dump", "label": "your game dump", "kind": "file",
        "extensions": ["iso"], "help": "The European disc.", "optional": false, "state": "ok"});
    let update = json!({"id": "update", "label": "the update", "kind": "folder",
        "extensions": [], "optional": true, "state": "missing"});
    let listed = |inputs: Value| {
        let mut games = copy("not_built", false);
        games[0]["inputs"] = inputs;
        games
    };
    let mut app = app_with(listed(json!([dump])));
    open(&mut app, "local:port");
    assert_eq!(hero_keys(&app)[0], "game:setup");
    assert!(!hero_keys(&app).contains(&"game:choose".into()));
    // One input: its picker opens at once, also when the job counts as a download.
    let failed = |extra: Value| {
        let mut fields = json!({"status": "The compiler stopped."});
        for (key, value) in extra.as_object().unwrap() {
            fields[key] = value.clone();
        }
        fields
    };
    let downloads = failed(json!({"category": "downloads"}));
    setup_job(&mut app, "a", "failed", downloads);
    assert_eq!(hero_keys(&app)[..2], ["game:setup", "game:choose"]);
    shows(&app, "The compiler stopped.");
    shows(&app, "The European disc.");
    let shown = words(&app);
    assert!(!shown.iter().any(|w| w.contains("1000")), "{shown:?}");
    calls();
    let _ = press(&mut app, "game:choose");
    assert_eq!(
        calls(),
        [(
            "app.pick-file",
            json!({"mode": "open", "extensions": ["iso"], "allFiles": "All files"})
        )]
    );
    reply(&mut app, picked("dump"), Ok(json!({"path": "/d/b.iso"})));
    reply(
        &mut app,
        Then::InputSet("port".into()),
        Ok(json!({"ok": true, "state": {"id": "dump", "state": "ok"}})),
    );
    assert_eq!(hero_keys(&app)[0], "game:setup");
    assert!(!hero_keys(&app).contains(&"game:choose".into()), "settled");
    // Two inputs: Choose asks which.
    library(&mut app, listed(json!([dump, update])));
    setup_job(&mut app, "b", "failed", failed(json!({})));
    let _ = press(&mut app, "game:choose");
    let options = &app.game.picker.as_ref().unwrap().options;
    let labels: Vec<_> = options.iter().map(|(_, label)| label.as_str()).collect();
    assert_eq!(labels, ["your game dump", "the update"]);
    calls();
    let _ = press(&mut app, "game:pick:1");
    assert_eq!(calls(), [("app.pick-file", json!({"mode": "folder"}))]);
    reply(&mut app, picked("update"), Ok(json!({"path": null})));
    // The input a setup names is offered alone, first, with its own filter.
    let named = failed(json!({"last_error_code": "input-invalid", "last_error_input": "dump"}));
    setup_job(&mut app, "c", "failed", named);
    assert_eq!(hero_keys(&app)[..2], ["game:choose", "game:setup"]);
    let _ = press(&mut app, "game:choose");
    assert_eq!(calls()[0].1["extensions"], json!(["iso"]));
    // No list, from a host before it: a failure that names no input offers Setup alone.
    reply(&mut app, picked("dump"), Ok(json!({"path": null})));
    library(&mut app, copy("not_built", false));
    setup_job(&mut app, "d", "failed", failed(json!({})));
    assert_eq!(hero_keys(&app)[0], "game:setup");
    assert!(!hero_keys(&app).contains(&"game:choose".into()));
}

#[test]
fn a_reply_for_one_game_reaches_it_while_another_page_is_open() {
    let mut games = copy("not_built", false);
    let other = json!({"id": "other", "title": "Other", "source": "port", "installed": false,
        "install_state": "not_built"});
    games.as_array_mut().unwrap().push(other);
    let mut app = app_with(games);
    let job = |id: &str, game: &str| {
        json!({"id": id, "kind": "extension", "store": "port", "game_id": game,
            "category": "game", "updated": 1, "order": 1, "phase": {"state": "failed"},
            "status": "Wrong dump.", "last_error_code": "input-invalid",
            "last_error_input": "dump", "progress": {}, "payload": {},
            "extension": {"item": "build", "label": "Build", "game": game}})
    };
    let _ = app.update(Message::Downloads(crate::views::downloads::Msg::Reply(
        crate::state::downloads::Then::Listed("local".into()),
        Ok(json!({"jobs": [job("a", "port"), job("b", "other")], "summary": {}})),
    )));
    open(&mut app, "local:other");
    reply(
        &mut app,
        Then::InputSet("port".into()),
        Ok(json!({"ok": true, "state": {"id": "dump", "state": "ok"}})),
    );
    assert_eq!(hero_keys(&app)[0], "game:choose", "its own failure stays");
    reply(
        &mut app,
        asked(),
        Err(json!({"code": "storage", "message": "Add a game location."})),
    );
    assert!(!words(&app).iter().any(|w| w == "Add a game location."));
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    open(&mut app, "local:port");
    assert_eq!(hero_keys(&app)[0], "game:setup", "settled by its own reply");
    shows(&app, "Add a game location.");
}

#[test]
fn a_shelf_cover_opens_the_page_of_a_game_that_waits() {
    let dump = json!({"id": "dump", "label": "your game dump", "kind": "file"});
    for (games, first) in [
        (needs(dump), "game:choose"),
        (copy("not_built", false), "game:setup"),
        (copy("stale", true), "game:setup"),
    ] {
        let mut app = app_with(games);
        app.library.shelf_view = true;
        let title = crate::views::library::shelf(&app)[0].key.clone();
        app.focus.focus(format!("tile:{title}"));
        let _ = app.update(CONFIRM);
        assert_eq!(app.route.selected.as_deref(), Some("local:port"));
        assert!(!app.library.embedded);
        assert_eq!(app.focus.focused.as_deref(), Some(first));
    }
}

fn panel_on(tab: Tab) -> App {
    let mut app = app_with(json!([{"id":"g","title":"G","source":"local"}]));
    open(&mut app, "local:g");
    let _ = open_panel(&mut app);
    let _ = app.update(Message::Game(Msg::Press(tab.key())));
    assert_eq!(app.panel.as_ref().unwrap().tab, tab);
    app
}

/// The panel's own dialogs have no route name; the pointer rests on their dangerous button and
/// the first press only shows the safe one.
fn rests(app: &mut App, mode: InputMode, danger: &str, safe: &str) {
    let _ = app.update(Message::Input(InputMode::Mouse));
    let _ = app.update(Message::Hover(danger.into()));
    let _ = app.update(Message::Navigate(mode, "confirm"));
    assert_eq!(app.focus.focused.as_deref(), Some(safe));
}
const KEYS: [InputMode; 2] = [InputMode::Keyboard, InputMode::Controller];

#[test]
fn a_resting_pointer_restores_no_saves() {
    for mode in KEYS {
        let mut app = panel_on(Tab::Saves);
        app.panel.as_mut().unwrap().restoring = Some(json!({"id": "b"}));
        app.focus.focus("panel:cancel");
        rests(&mut app, mode, "panel:restore", "panel:cancel");
        let p = app.panel.as_ref().unwrap();
        assert!(p.restoring.is_some() && !p.busy);
    }
}

#[test]
fn a_resting_pointer_moves_no_saves() {
    for mode in KEYS {
        let mut app = panel_on(Tab::Saves);
        let saves = &mut app.panel.as_mut().unwrap().native_saves;
        saves.app = Some("620".into());
        saves.job = json!({"operationId": "o", "state": "ready", "reviewId": "r", "summary": {}});
        let (danger, safe) = ("panel:native-saves:confirm", "panel:native-saves:cancel");
        app.focus.focus(safe);
        rests(&mut app, mode, danger, safe);
        let saves = &app.panel.as_ref().unwrap().native_saves;
        assert!(saves.ready() && !saves.busy);
    }
}

#[test]
fn a_resting_pointer_presses_no_button_that_asks_first() {
    for mode in KEYS {
        let mut app = panel_on(Tab::Saves);
        let item = json!({"kind": "button", "id": "wipe", "label": "Wipe", "danger": true});
        let panel = app.panel.as_mut().unwrap();
        panel.field = game_panel::fields::Draft::new(&item);
        panel.page = json!({"sections": [{"surface": "panel", "tab": "source", "id": "s",
            "items": [item]}]});
        panel.tab = Tab::Source;
        app.focus.focus("panel:field:cancel");
        rests(&mut app, mode, "panel:field:save", "panel:field:cancel");
        let field = app.panel.as_ref().unwrap().field.as_ref();
        assert!(field.is_some_and(|f| !f.submitting));
    }
}

/// Reset Windows setup asked.
fn resetting() -> App {
    let mut app = panel_on(Tab::Maintenance);
    let mut env = game_panel::environment::Environment::default();
    env.settings = json!({"environmentId": "a"});
    app.panel.as_mut().unwrap().maintenance.refresh(&env);
    let _ = app.update(Message::Game(Msg::Press("panel:env:reset".into())));
    app
}

#[test]
fn a_resting_pointer_resets_no_windows_setup() {
    for mode in KEYS {
        let mut app = resetting();
        app.focus.focus("panel:env:dismiss");
        rests(&mut app, mode, "panel:env:confirm", "panel:env:dismiss");
        let m = &app.panel.as_ref().unwrap().maintenance;
        assert!(m.review.is_some() && !m.busy);
    }
}

#[test]
fn reset_windows_setup_opens_on_cancel() {
    let mut app = resetting();
    assert_eq!(app.focus.focused.as_deref(), Some("panel:env:dismiss"));
    app.input.mode = InputMode::Controller;
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    let p = app.panel.as_ref().unwrap();
    assert!(p.maintenance.review.is_none() && !p.maintenance.busy);
}

/// Run installer or patch once took the place of Remove from library.
#[test]
fn a_game_added_by_hand_can_be_patched_and_removed_from_its_panel() {
    let app = app_with(json!([
        {"id": "local:7", "title": "Doom", "source": "local"},
        {"id": "steam:620", "title": "Portal 2", "source": "steam", "source_id": "620"},
    ]));
    let ids = |id: &str| -> Vec<&str> {
        let game = app.library.games.iter().find(|g| g.id == id).unwrap();
        let rows = maintenance_rows(&app, game).into_iter();
        rows.map(|row| row.id).collect()
    };
    let own = ids("local:7");
    assert_eq!(own[own.len() - 3..], ["patch", "remove-local", "hide"]);
    assert!(
        !ids("steam:620")
            .iter()
            .any(|id| ["patch", "remove-local"].contains(id))
    );
}

#[test]
fn a_recomp_among_the_copies_of_its_game_goes_by_its_own_name() {
    let app = app_with(json!([
        {"id": "a", "title": "Star Quest", "source": "local"},
        {"id": "b", "title": "Star Quest", "source": "longshot", "copy_name": "Longshot"},
    ]));
    let name = |id: &str| {
        let game = app.library.games.iter().find(|g| g.id == id).unwrap();
        variants::label(game)
    };
    assert_eq!(name("b"), "Longshot");
    assert_ne!(name("a"), "Longshot");
}

/// Two copies of one game: the owner's own, and a recomp in `state`.
fn beside_a_recomp(state: &str) -> App {
    app_with(json!([
        {"id": "own", "title": "Star Quest", "title_key": "name:star quest", "source": "local",
         "installed": true},
        {"id": "ext:longshot:1", "title": "Star Quest", "title_key": "name:star quest",
         "source": "longshot", "extension": "longshot", "copy_name": "Longshot",
         "source_name": "Longshot", "extension_badge": "icon", "recomp": true,
         "installed": state == "stale", "install_state": state,
         "needs": "Your game dump",
         "needs_input": {"id": "dump", "label": "Your game dump", "kind": "file"}}
    ]))
}

#[test]
fn a_copy_that_needs_setup_can_be_chosen_and_its_page_sets_it_up() {
    const RECOMP: &str = "local:ext:longshot:1";
    for (state, main) in [
        ("needs_input", "game:choose"),
        ("not_built", "game:setup"),
        ("stale", "game:play"),
    ] {
        let mut app = beside_a_recomp(state);
        let title = title_of(&app, "local:own").unwrap();
        open(&mut app, &title.key);
        assert_eq!(current(&app).unwrap().id, "own", "{state}");
        app.focus.focus("game:variants");
        let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
        assert!(app.game.variants_open, "{state}: {:?}", app.focus.focused);
        let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
        let copy = format!("variant:select:{RECOMP}");
        assert_eq!(app.focus.focused, Some(copy), "{state}");
        let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
        assert_eq!(app.route.selected.as_deref(), Some(RECOMP), "{state}");
        assert!(!app.game.variants_open, "{state}");
        let _ = app.update(Message::Navigate(InputMode::Controller, "left"));
        assert_eq!(app.focus.focused.as_deref(), Some(main), "{state}");
    }
}

#[test]
fn the_store_leads_to_the_recomp_and_not_to_the_titles_first_copy() {
    let mut app = beside_a_recomp("needs_input");
    let title = title_of(&app, "local:own").unwrap();
    assert_eq!(app.library.games[title.first].id, "own", "it plays first");
    let _ = crate::views::next::follow(&mut app, "longshot");
    let _ = app.update(Message::Input(InputMode::Controller));
    assert_eq!(current(&app).unwrap().id, "ext:longshot:1");
    let _ = app.update(Message::Game(Msg::Press("game:choose".into())));
    assert_eq!(current(&app).unwrap().id, "ext:longshot:1");
    assert!(app.game.choosing);
}

/// Two copies as in `beside_a_recomp`, the page of the recomp open.
fn recomp_open() -> App {
    let mut app = beside_a_recomp("stale");
    let _ = crate::views::next::follow(&mut app, "longshot");
    let _ = app.update(Message::Input(InputMode::Controller));
    app
}

const PICKED: &str = "/games/old";
fn found(token: &str, existing: Value) -> Value {
    json!({"found": {"files": 214, "bytes": 1024, "newest": 5}, "existing": existing, "token": token})
}

#[test]
fn saves_are_brought_to_a_recomp_after_the_owner_saw_them() {
    use crate::views::dialogs;
    let mut app = recomp_open();
    let key = "local:ext:longshot:1";
    let offers = |app: &App, id: &str| {
        let game = app.library.games.iter().find(|g| g.id == id).unwrap();
        maintenance_rows(app, game)
            .iter()
            .any(|row| row.id == "bring-saves")
    };
    assert!(offers(&app, "ext:longshot:1"));
    assert!(!offers(&app, "own"), "the other copy keeps its saves");
    assert!(!offers(&beside_a_recomp("not_built"), "ext:longshot:1"));

    GAME_CALLS.with_borrow_mut(Vec::clear);
    let game = current(&app).unwrap().clone();
    let _ = bring_saves::pick(&mut app, &game);
    let _ = bring_saves::pick(&mut app, &game);
    let reply = |then, reply| Message::Game(Msg::Reply(then, reply));
    let _ = app.update(reply(
        Then::SavesPicked(key.into()),
        Ok(json!({"path": PICKED})),
    ));
    let calls = GAME_CALLS.with_borrow_mut(std::mem::take);
    assert_eq!(
        calls,
        [
            ("app.pick-file", json!({"mode": "folder"})),
            (
                "game.saves.check",
                json!({"game": "ext:longshot:1", "path": PICKED})
            ),
        ],
        "one press, one picker"
    );
    let checked = |answer| reply(Then::SavesChecked(key.into(), PICKED.into()), answer);
    let _ = app.update(checked(Ok(found(
        "one",
        json!({"files": 3, "bytes": 9, "newest": 4}),
    ))));
    let Some(open) = &app.dialogs.open else {
        panic!("it asks first")
    };
    let view = open.view("", false);
    assert_eq!(view.title, "Bring these saves to Longshot?");
    assert!(view.lines[0].starts_with("214 files"), "{:?}", view.lines);
    assert!(view.lines[1].contains("3 files") && view.lines.len() == 3);
    let answer = open.answer("confirm");
    assert!(
        matches!(&answer, Some(crate::state::dialogs::Answer::BringSaves { token, .. }) if token == "one")
    );

    // They changed since: read again, and shown again.
    let brought = |answer| {
        let msg = dialogs::app::Msg::Brought(key.into(), PICKED.into(), answer);
        Message::Dialogs(msg)
    };
    let _ = app.update(brought(Err(json!({"code": "saves-changed"}))));
    assert!(app.dialogs.open.is_none());
    let calls = GAME_CALLS.with_borrow_mut(std::mem::take);
    assert_eq!(calls.last().unwrap().0, "game.saves.check");
    let _ = app.update(checked(Ok(found("two", Value::Null))));
    assert_eq!(
        app.dialogs
            .open
            .as_ref()
            .unwrap()
            .view("", false)
            .lines
            .len(),
        1
    );
    // A refusal stays in the question.
    let _ = app.update(brought(Err(json!({"code": "host-busy", "message": "raw"}))));
    assert_eq!(
        app.dialogs.error.as_deref(),
        Some("Close the running game first.")
    );
    let _ = app.update(brought(Ok(json!({"backup": null}))));
    assert!(app.dialogs.open.is_none() && app.game.bringing.is_none());
}

#[test]
fn a_folder_without_saves_says_so_and_can_be_picked_again() {
    let mut app = recomp_open();
    let key = "local:ext:longshot:1".to_owned();
    app.game.bringing = Some(key.clone());
    let error = Err(json!({"code": "saves-not-found", "message": "raw"}));
    let _ = app.update(Message::Game(Msg::Reply(
        Then::SavesChecked(key, PICKED.into()),
        error,
    )));
    assert!(app.dialogs.open.is_none() && app.game.bringing.is_none());
    let told = app.game.notice.as_ref().map(|(words, _)| words.as_str());
    assert_eq!(told, Some("No saves of this game are in that folder."));
}

#[test]
fn a_recomps_page_and_copies_carry_its_name_and_ask_for_its_picture() {
    let mut app = recomp_open();
    let words = crate::test_support::texts(app.view());
    assert!(words.iter().any(|w| w == "Longshot"), "{words:?}");
    assert!(!words.iter().any(|w| w == "longshot"), "{words:?}");
    let game = current(&app).unwrap().clone();
    let bare = format!("{:?}", app.game.icons);
    assert!(bare.contains("\"icon\""), "it is asked for: {bare}");
    // The other copy's page asks for it too, since Variants shows both.
    let mut other = beside_a_recomp("stale");
    let title = title_of(&other, "local:own").unwrap();
    open(&mut other, &title.key);
    assert_eq!(current(&other).unwrap().id, "own");
    assert!(format!("{:?}", other.game.icons).contains("\"icon\""));
    app.game
        .icons
        .sent(&game, "data:image/svg+xml;base64,PHN2Zy8+");
    assert!(icons::has_badge(&app, &game));
}
