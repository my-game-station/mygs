use super::*;
use crate::input::InputMode;
use crate::state::downloads::Then;
use crate::views::library::Msg as LibraryMsg;
use serde_json::{Value, json};

fn app_with_jobs(jobs: Value) -> App {
    let mut app = App::default();
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": [], "hidden": []},
        "profiles": [],
        "localAvailable": true,
    }))));
    app.game.stores = vec![json!({"source": "steam", "identity": {"id": "steam"}})];
    let _ = app.update(Message::Library(LibraryMsg::Read(
            "local".into(),
            Ok(json!({"online": true, "games": [
                {"id": "steam:10", "title": "Portal", "source": "steam", "source_id": "10", "installed": false},
            ]})),
        )));
    let _ = app.update(Message::Open(Section::Downloads));
    let _ = app.update(Message::Downloads(Msg::Reply(
            Then::Listed("local".into()),
            Ok(json!({"jobs": jobs, "summary": {"bytes_per_second": 0, "active": 1, "free_space": null}})),
        )));
    app
}

fn job(id: &str, state: &str, order: u32) -> Value {
    json!({"id": id, "kind": "download", "store": "steam", "game_id": "steam:10",
               "title": null, "updated": order, "order": order, "phase": {"state": state},
               "status": "", "progress": {}, "payload": {}})
}

fn keys(app: &App) -> Vec<String> {
    layout(app).into_iter().map(|(k, ..)| k).collect()
}

#[test]
fn opening_the_page_reads_and_its_rows_feed_the_tab_and_the_library() {
    let app = app_with_jobs(json!([job("a", "running", 1), job("q", "queued", 2)]));
    assert!(app.downloads_open);
    assert_eq!(app.downloads_active, 2);
    assert!(
        app.library.downloading.contains("local:steam:10"),
        "the game ranks as downloading"
    );
    assert_eq!(
        keys(&app),
        [
            "job:local:a:pause",
            "job:local:a:cancel",
            "job:local:q:pause",
            "job:local:q:cancel"
        ]
    );
    // The row takes the library game's title.
    let row = game_of(&app, &app.downloads.jobs()[0]).map(|g| g.title.clone());
    assert_eq!(row.as_deref(), Some("Portal"));
}

#[test]
fn the_pad_walks_from_the_tab_into_the_rows_and_a_acts_once() {
    let mut app = app_with_jobs(json!([job("a", "running", 1), job("q", "queued", 2)]));
    assert_eq!(interval(&app), Duration::from_secs(1));
    app.input.mode = InputMode::Controller;
    assert_eq!(app.focus.focused.as_deref(), Some("job:local:a:pause"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_eq!(app.focus.focused.as_deref(), Some("job:local:a:cancel"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(app.focus.focused.as_deref(), Some("job:local:q:cancel"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert_eq!(app.downloads.acting, 1, "Cancel was sent");
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert_eq!(app.downloads.acting, 1, "one action at a time");
    // The host paused the row: focus stays on the row's first button.
    let _ = app.update(Message::Downloads(Msg::Reply(Then::Acted, Ok(json!({})))));
    let _ = app.update(Message::Downloads(Msg::Reply(
        Then::Listed("local".into()),
        Ok(json!({"jobs": [job("a", "paused_by_user", 1)], "summary": {}})),
    )));
    assert_eq!(app.focus.focused.as_deref(), Some("job:local:a:resume"));
}

#[test]
fn drag_previews_only_local_rows_then_commits_one_drop_or_cancels() {
    let mut app = app_with_jobs(json!([
        job("a", "queued", 1),
        job("b", "queued", 2),
        job("c", "queued", 3)
    ]));
    let d = &mut app.downloads;
    d.begin_drag("a".into());
    d.drag_over("c");
    let mut rows = d.groups().queued;
    rows.insert(
        1,
        Job {
            host_id: Some("deck".into()),
            id: "remote".into(),
            ..Job::default()
        },
    );
    d.preview(&mut rows);
    assert_eq!(
        rows.iter().map(|j| j.id.as_str()).collect::<Vec<_>>(),
        ["b", "remote", "c", "a"]
    );
    assert!(d.drop_drag(true).is_empty());
    d.begin_drag("b".into());
    assert!(d.drop_drag(false).is_empty());
    d.begin_drag("c".into());
    d.drag_over("a");
    let jobs = d.drop_drag(false);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].op, "jobs.reorder");
    assert_eq!(jobs[0].payload, json!({"id":"c","before":"a"}));
    let mut rows = d.groups().queued;
    d.preview(&mut rows);
    assert_eq!(
        rows.iter().map(|j| j.id.as_str()).collect::<Vec<_>>(),
        ["c", "a", "b"]
    );
    d.reply(Then::Acted, Err(json!({})), &[]);
    let mut rows = d.groups().queued;
    d.preview(&mut rows);
    assert_eq!(
        rows.iter().map(|j| j.id.as_str()).collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
}

#[test]
fn lt_and_rt_move_the_focused_queued_row() {
    let mut app = app_with_jobs(json!([job("q1", "queued", 1), job("q2", "queued", 2)]));
    app.focus.focus("job:local:q2:pause");
    app.input.mode = InputMode::Controller;
    let _ = app.update(Message::Navigate(
        InputMode::Controller,
        "previous-settings",
    ));
    assert_eq!(app.downloads.acting, 1, "jobs.reorder was sent");
}

#[test]
fn clear_on_a_row_with_files_asks_and_back_keeps_them() {
    let mut app = app_with_jobs(json!([job("f", "failed", 1)]));
    assert!(
        keys(&app).contains(&CLEAR.to_owned()),
        "Clear sits on Finished"
    );
    let _ = app.update(Message::Downloads(Msg::Press("job:local:f:clear".into())));
    assert_eq!(app.route.modal, ASK_CLEAR);
    assert_eq!(app.focus.focused.as_deref(), Some(KEEP), "Back first");
    assert_eq!(crate::views::window::keys(&app), [KEEP, DELETE]);
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert!(app.route.modal.is_empty());
    assert!(app.downloads.clearing.is_none());
    assert_eq!(app.downloads.acting, 0, "nothing was deleted");
    // Delete files deletes, and the question leaves once the host answered.
    let _ = app.update(Message::Downloads(Msg::Press(CLEAR.into())));
    assert_eq!(app.route.modal, ASK_CLEAR);
    let _ = app.update(Message::Downloads(Msg::Press(DELETE.into())));
    assert_eq!(app.downloads.acting, 1);
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert_eq!(
        app.route.modal, ASK_CLEAR,
        "a question deleting files stays"
    );
    let _ = app.update(Message::Downloads(Msg::Reply(Then::Cleared, Ok(json!({})))));
    assert!(app.route.modal.is_empty());
}

#[test]
fn an_empty_list_offers_the_library() {
    let mut app = app_with_jobs(json!([]));
    assert_eq!(interval(&app), Duration::from_secs(2));
    assert_eq!(app.focus.focused.as_deref(), Some(OPEN_LIBRARY));
    assert_eq!(keys(&app), [OPEN_LIBRARY]);
    let _ = app.update(Message::Downloads(Msg::Press(OPEN_LIBRARY.into())));
    assert_eq!(app.route.section, Section::Library);
    assert!(!app.downloads_open);
}

#[test]
fn switching_input_never_changes_the_downloads_layout() {
    let mut app = app_with_jobs(json!([job("a", "running", 1), job("f", "failed", 2)]));
    let boxes = |app: &App| crate::input::layout_boxes(view(app));
    let _ = app.update(Message::Input(InputMode::Mouse));
    let _ = app.update(Message::Hover("job:local:a:pause".into()));
    let mouse = boxes(&app);
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(mouse, boxes(&app));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "down"));
    assert_eq!(mouse, boxes(&app));
}

#[test]
fn passive_completion_does_not_transfer_focus_to_remove() {
    let mut app = app_with_jobs(json!([job("a", "running", 1)]));
    assert_eq!(app.focus.focused.as_deref(), Some("job:local:a:pause"));
    let _ = app.update(Message::Downloads(Msg::Reply(
        Then::Listed("local".into()),
        Ok(json!({"jobs":[job("a","completed",1)]})),
    )));
    assert_eq!(app.focused_section(), Some(Section::Downloads));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "confirm"));
    assert_eq!(app.downloads.acting, 0);
}

#[test]
fn the_app_never_puts_focus_on_clear_a_bin_or_cancel() {
    // The first control of each list: Clear, and Cancel of a game being played.
    for state in ["completed", "paused_while_playing"] {
        let first = app_with_jobs(json!([job("a", state, 1)]));
        assert_eq!(first.focused_section(), Some(Section::Downloads), "{state}");
        let mut app = app_with_jobs(json!([job("b", "running", 1)]));
        let _ = app.update(Message::Downloads(Msg::Reply(
            Then::Listed("local".into()),
            Ok(json!({"jobs": [job("a", state, 1)]})),
        )));
        assert_eq!(app.focused_section(), Some(Section::Downloads), "{state}");
        let _ = app.update(Message::Open(Section::Library));
        app.downloads.last_control = Some("job:local:a:clear".into());
        let _ = app.update(Message::Open(Section::Downloads));
        assert_eq!(app.focused_section(), Some(Section::Downloads), "{state}");
    }
}

/// A press on a button of one download, let go when another one arrived above it, when another
/// one took its place, or when its own row has a new button there.
#[test]
fn a_press_is_only_for_the_button_it_began_on() {
    let own = job("b", "running", 2);
    let paused = json!([job("b", "paused_by_user", 2)]);
    for (name, key, after) in [
        ("the same", "cancel", json!([own])),
        ("arrives", "cancel", json!([job("a", "running", 1), own])),
        ("replaced", "cancel", json!([job("a", "running", 1)])),
        ("pause to resume", "pause", paused),
    ] {
        let mut app = app_with_jobs(json!([own]));
        let mut stage = crate::test_support::Stage::new(app.window_size);
        let key = format!("job:local:b:{key}");
        let at = stage.find(app.view_with_accessibility(true), &key);
        let at = at.unwrap().center();
        let view = app.view_with_accessibility(true);
        assert!(stage.mouse(view, true, at).is_empty(), "{name}");
        let _ = app.update(Message::Downloads(Msg::Reply(
            Then::Listed("local".into()),
            Ok(json!({"jobs": after})),
        )));
        let sent = stage.mouse(app.view_with_accessibility(true), false, at);
        let press = |m: &&Message| matches!(m, Message::Downloads(Msg::Press(_)));
        let presses = sent.iter().filter(press).count();
        assert_eq!(presses, usize::from(name == "the same"), "{name}");
    }
}

#[test]
fn reopening_the_queue_recalls_the_control_or_enters_the_first_available_job() {
    let mut app = app_with_jobs(json!([job("a", "running", 1), job("b", "queued", 2)]));
    let _ = app.update(Message::Input(InputMode::Controller));
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(app.focus.focused.as_deref(), Some("job:local:b:pause"));
    let _ = app.update(Message::Open(Section::Library));
    let _ = app.update(Message::Open(Section::Downloads));
    assert_eq!(app.focus.focused.as_deref(), Some("job:local:b:pause"));
    let _ = app.update(Message::Open(Section::Library));
    app.downloads.local.jobs.pop();
    let _ = app.update(Message::Open(Section::Downloads));
    assert_eq!(app.focus.focused.as_deref(), Some("job:local:a:pause"))
}

#[test]
fn moving_a_dragged_queue_row_detaches_its_focus() {
    let mut app = app_with_jobs(json!([job("a", "queued", 1), job("b", "queued", 2)]));
    let _ = app.update(Message::Downloads(Msg::Drag("a".into())));
    assert_eq!(app.focus.focused.as_deref(), Some("drag:a"));
    let _ = app.update(Message::Downloads(Msg::Over("b".into())));
    assert!(app.focus.focused.is_none());
    let _ = app.update(Message::Downloads(Msg::Drop(false)));
    assert_eq!(app.downloads.acting, 1);
}

#[test]
fn a_list_that_arrives_during_a_drag_leaves_it() {
    let rows = json!([job("a", "queued", 1), job("b", "queued", 2)]);
    let mut app = app_with_jobs(rows.clone());
    let _ = app.update(Message::Downloads(Msg::Drag("a".into())));
    let _ = app.update(Message::Downloads(Msg::Over("b".into())));
    for host in ["local", "den"] {
        let _ = app.update(Message::Downloads(Msg::Reply(
            Then::Listed(host.into()),
            Ok(json!({"jobs": rows.clone(), "summary": {}})),
        )));
    }
    assert!(app.downloads.drag.is_some());
    let _ = app.update(Message::Downloads(Msg::Drop(false)));
    assert_eq!(app.downloads.acting, 1, "the new order was sent");
}

#[test]
fn cancelled_download_hands_focus_to_first_download_not_retry() {
    let mut app = app_with_jobs(json!([job("a", "running", 1), job("b", "queued", 2)]));
    let _ = app.update(Message::Downloads(Msg::Press("job:local:b:cancel".into())));
    let _ = app.update(Message::Downloads(Msg::Reply(Then::Acted, Ok(json!({})))));
    let _ = app.update(Message::Downloads(Msg::Reply(
        Then::Listed("local".into()),
        Ok(json!({"jobs":[job("a","running",1),job("b","cancelled",2)]})),
    )));
    assert_eq!(app.focus.focused.as_deref(), Some("job:local:a:pause"));
}

#[test]
fn back_from_downloads_restores_the_library_tile() {
    let mut app = app_with_jobs(json!([]));
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert_eq!(app.route.section, Section::Library);
    assert_eq!(app.focus.focused.as_deref(), Some("tile:local:steam:10"));
}

#[test]
fn alert_moves_the_row_focus_boxes_with_the_content() {
    let mut app = app_with_jobs(json!([job("a", "running", 1)]));
    let row = |app: &App| {
        let controls = layout(app).into_iter();
        let mut rows = controls.filter(|(key, _)| key.starts_with("job:"));
        rows.next().unwrap().1.top
    };
    let top = row(&app);
    app.downloads.action_error = Some("Failed".into());
    let shift = row(&app) - top;
    assert!(shift > tokens::SPACE_8 + tokens::BUTTON_HEIGHT);
    app.downloads.error = Some("Unavailable".into());
    assert!((row(&app) - top - 2. * shift).abs() < 0.1);
}

#[test]
fn a_list_that_can_not_be_read_opens_on_retry() {
    let mut app = app_with_jobs(json!([]));
    let failed = Err(json!({"message": "No answer"}));
    let _ = app.update(Message::Downloads(Msg::Reply(
        Then::Listed("local".into()),
        failed,
    )));
    assert_eq!(app.focus.focused.as_deref(), Some(READ_AGAIN));
    let again = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert!(again.units() > 0, "it reads again");
}

#[test]
fn before_the_first_reply_the_page_does_not_say_there_is_nothing() {
    let mut app = App::default();
    let _ = app.update(Message::Open(Section::Downloads));
    let words = crate::test_support::texts(view(&app));
    assert!(
        !words.iter().any(|w| w.contains("No ")),
        "{words:?}: nothing was read yet"
    );
}

#[test]
fn clear_says_which_download_or_how_many_and_how_much() {
    let half = |id: &str| {
        let mut job = job(id, "failed", 1);
        job["game_id"] = json!(format!("steam:{id}"));
        job["title"] = json!(format!("Game {id}"));
        job["progress"] = json!({"done": 5_368_709_120_u64});
        job
    };
    let asks = |jobs: Value| {
        let mut app = app_with_jobs(jobs);
        let _ = app.update(Message::Downloads(Msg::Press(CLEAR.into())));
        crate::test_support::texts(app.window_view().unwrap())
    };
    let one = asks(json!([half("1"), job("d", "completed", 2)]));
    assert!(one.iter().any(|w| w == "Game 1 · 5 GB"), "{one:?}");
    let two = asks(json!([half("1"), half("2")]));
    assert!(two.iter().any(|w| w == "2 downloads · 10 GB"), "{two:?}");
}

#[test]
fn a_resting_pointer_deletes_no_files() {
    for mode in [InputMode::Keyboard, InputMode::Controller] {
        let mut app = app_with_jobs(json!([job("f", "failed", 1)]));
        let _ = app.update(Message::Input(InputMode::Mouse));
        let _ = app.update(Message::Downloads(Msg::Press("job:local:f:clear".into())));
        let _ = app.update(Message::Hover(DELETE.into()));
        let _ = app.update(Message::Navigate(mode, "confirm"));
        assert_eq!(
            (app.route.modal.as_str(), app.downloads.acting),
            (ASK_CLEAR, 0)
        );
        assert_eq!(app.focus.focused.as_deref(), Some(KEEP));
    }
}
