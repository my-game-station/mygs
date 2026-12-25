use super::*;
use crate::focus::Direction;
use crate::state::banners::{Action, Banners, Kind, Severity};
use serde_json::{Value, json};
use std::time::Duration;

const T0: Duration = Duration::ZERO;
const DAY: f64 = 86_400_000.0;

fn host(id: &str, kind: &str, title: &str, body: &str, action: Value) -> Value {
    json!({"id": id, "kind": kind, "severity": "info", "title": title, "body": body,
               "action": action, "updated": 1, "count": 1, "resolved": false, "presented": false})
}

#[test]
fn a_host_notification_reads_title_and_body_and_drops_a_body_with_a_path() {
    let row = from_host(&host(
        "a",
        "event",
        "Installed",
        "Portal is ready",
        Value::Null,
    ))
    .expect("a row");
    assert_eq!(row.message, "Installed: Portal is ready");
    assert_eq!(
        (row.kind, row.severity, row.count),
        (Kind::Event, Severity::Info, 1)
    );
    let row = from_host(&host(
        "b",
        "needs_owner",
        "Move failed",
        "see /home/a/x",
        Value::Null,
    ))
    .expect("a row");
    assert_eq!(row.message, "Move failed", "the path never shows");
    assert_eq!(row.kind, Kind::NeedsOwner);
    assert_eq!(without_paths("50/50 done"), "50/50 done");
    for text in [
        "at ~/Games",
        "missing `/home/a/b`",
        "in [/srv/x]",
        "<~/x> gone",
        "a,/srv/b",
        "(/srv/x)",
        "open file:///home/a",
        "open FILE://host/a",
        r"at Z:\games\a.exe",
        r"(c:\x)",
    ] {
        assert_eq!(without_paths(text), "", "{text}");
    }
    for text in ["see https://example.org/a", "and/or", "Disc 1, 2/3"] {
        assert_eq!(without_paths(text), text);
    }
    // A join offer's body is the whole sentence.
    let offer = host(
        "c",
        "needs_owner",
        "Join",
        "Deck wants to join",
        json!({
            "kind": "group_join", "target": "0123456789abcdef0123456789abcdef"}),
    );
    assert_eq!(from_host(&offer).unwrap().message, "Deck wants to join");
    assert!(from_host(&host("", "event", "x", "", Value::Null)).is_none());
}

#[test]
fn host_actions_are_checked_before_they_are_kept() {
    let act = |kind: &str, target: Value| host_action(&json!({"kind": kind, "target": target}));
    assert_eq!(
        act("open_game", json!("steam:620")),
        Some(Action::OpenGame("steam:620".into()))
    );
    assert_eq!(act("open_job", json!("")), None);
    assert_eq!(act("group_join", json!("not-hex")), None);
    assert_eq!(
        act("group_join", json!("0123456789abcdef0123456789abcdef")),
        Some(Action::GroupJoin("0123456789abcdef0123456789abcdef".into()))
    );
    assert_eq!(
        act(
            "extension_update",
            json!({"id": "rpcs3", "tag": "v1", "version": "1.0"})
        ),
        Some(Action::ExtensionUpdate {
            id: "rpcs3".into(),
            tag: "v1".into(),
            version: "1.0".into(),
            agreed: None,
        })
    );
    assert_eq!(
        act(
            "extension_update",
            json!({"id": "Bad Id", "tag": "v1", "version": "1"})
        ),
        None
    );
    assert_eq!(
        act(
            "join_controllers",
            json!({"hostId": "h1", "instance": "abc-1"})
        ),
        Some(Action::JoinControllers {
            host_id: "h1".into(),
            instance: "abc-1".into()
        })
    );
    assert_eq!(act("something_else", json!("x")), None);
    let label = |language| action_label(language, &Action::OpenJob("j".into()));
    assert_eq!(label(Language::En), "View downloads");
    assert_eq!(label(Language::Ar), "عرض التنزيلات");
}

#[test]
fn messages_lose_links_bearer_tokens_and_control_characters() {
    assert_eq!(
        safe_message("Open https://x.test/a?code=1 now\u{7}"),
        "Open [link] now"
    );
    assert_eq!(
        safe_message("Bearer abc.def failed"),
        "Bearer [redacted] failed"
    );
    assert_eq!(safe_message(&"a".repeat(1200)).len(), 1000);
    assert_eq!(
        safe_message("password = abc api-key: xyz"),
        "password=[redacted] api-key=[redacted]"
    );
}

fn banners_with(rows: &[Value]) -> Banners {
    let mut banners = Banners::default();
    for (n, row) in rows.iter().enumerate() {
        banners.add_host(row, true, n as f64, T0, false);
    }
    banners
}

#[test]
fn needs_you_comes_first_then_one_section_per_day_newest_first() {
    let mut banners = Banners::default();
    let now = 20.0 * DAY + 3_600_000.0;
    banners.add_host(
        &host("old", "event", "Old", "", Value::Null),
        false,
        now - 5.0 * DAY,
        T0,
        false,
    );
    banners.add_host(
        &host("y", "event", "Yesterday", "", Value::Null),
        false,
        now - DAY,
        T0,
        false,
    );
    banners.add_host(
        &host("t", "event", "Today", "", Value::Null),
        false,
        now - 60_000.0,
        T0,
        false,
    );
    banners.add_host(
        &host("n", "needs_owner", "Needs", "", Value::Null),
        false,
        now - 9.0 * DAY,
        T0,
        false,
    );
    let labels: Vec<(String, Vec<&str>)> = sections(&banners.items, now, Language::En)
        .into_iter()
        .map(|s| {
            (
                s.label,
                s.items.iter().map(|t| t.message.as_str()).collect(),
            )
        })
        .collect();
    assert_eq!(
        labels,
        [
            ("Needs you".to_owned(), vec!["Needs"]),
            ("Today".to_owned(), vec!["Today"]),
            ("Yesterday".to_owned(), vec!["Yesterday"]),
            ("16 Jan".to_owned(), vec!["Old"]),
        ]
    );
}

#[test]
fn neighbours_about_the_same_thing_stack_and_the_order_never_changes() {
    let bundles = bundle(vec!["a", "a", "b", "", "", "a"], |s| s.to_string());
    assert_eq!(
        bundles,
        [vec!["a", "a"], vec!["b"], vec![""], vec![""], vec!["a"]]
    );
    assert_eq!(split_message("Installed: Portal"), ("Installed", "Portal"));
    assert_eq!(split_message("Plain"), ("Plain", ""));
}

#[test]
fn a_notification_is_about_what_it_opens_never_its_wording() {
    let banners = banners_with(&[
        host(
            "a",
            "event",
            "x",
            "",
            json!({"kind": "open_job", "target": "j"}),
        ),
        host(
            "b",
            "event",
            "x",
            "",
            json!({"kind": "group_join", "target": "0123456789abcdef0123456789abcdef"}),
        ),
        host("c", "needs_owner", "x", "", Value::Null),
    ]);
    let of = |id: &str| banners.items.iter().find(|t| t.id == id).unwrap();
    assert_eq!(category(of("host-a")), Category::Download);
    assert_eq!(category(of("host-b")), Category::Device);
    assert_eq!(
        category_label(Language::En, Category::Download),
        "Downloads"
    );
    assert_eq!(category_label(Language::Ar, Category::Device), "الأجهزة");
    let sections = super::sections(&banners.items, 0., Language::Ar);
    assert_eq!(sections[0].label, "بحاجة إليك");
    assert_eq!(icon_name(of("host-b")), "monitor-smartphone");
    assert_eq!(icon_name(of("host-c")), "bell-ring");
}

#[test]
fn the_pad_moves_between_items_keeping_the_column_and_up_from_the_top_is_clear_all() {
    let rows = [
        RowShape {
            action: true,
            dismiss: true,
        },
        RowShape {
            action: false,
            dismiss: true,
        },
        RowShape {
            action: false,
            dismiss: false,
        },
    ];
    let at = |row, col| Pos { row, col };
    assert_eq!(
        panel_move(Direction::Right, at(0, 0), &rows, true),
        Some(at(0, 1))
    );
    assert_eq!(
        panel_move(Direction::Right, at(0, 1), &rows, true),
        Some(at(0, 2))
    );
    assert_eq!(panel_move(Direction::Right, at(0, 2), &rows, true), None);
    assert_eq!(
        panel_move(Direction::Down, at(0, 1), &rows, true),
        Some(at(1, 0))
    );
    assert_eq!(
        panel_move(Direction::Down, at(0, 2), &rows, true),
        Some(at(1, 2))
    );
    assert_eq!(
        panel_move(Direction::Down, at(1, 2), &rows, true),
        Some(at(2, 0))
    );
    assert_eq!(panel_move(Direction::Down, at(2, 0), &rows, true), None);
    assert_eq!(
        panel_move(Direction::Up, at(0, 1), &rows, true),
        Some(at(-1, 0))
    );
    assert_eq!(panel_move(Direction::Up, at(0, 1), &rows, false), None);
    assert_eq!(
        panel_move(Direction::Down, at(-1, 0), &rows, true),
        Some(at(0, 0))
    );
}

#[test]
fn the_poll_reads_the_list_and_the_pending_then_marks_them_presented() {
    let mut notices = Notices::default();
    let mut banners = Banners::default();
    let ops: Vec<&str> = notices.poll().iter().map(|r| r.op).collect();
    assert_eq!(ops, ["notifications.list", "notifications.pending"]);
    assert!(notices.poll().is_empty(), "one poll at a time");
    let more = notices.reply(
        Then::Pending,
        Ok(json!({"notifications": [host("a", "event", "Ready", "", Value::Null)]})),
        &mut banners,
        0.0,
        T0,
        false,
    );
    assert_eq!(more.len(), 1);
    assert_eq!(
        (more[0].op, &more[0].payload),
        ("notifications.presented", &json!({"ids": ["a"]}))
    );
    assert_eq!(
        banners.visible().len(),
        1,
        "a new host notification banners"
    );
    assert_eq!(notices.poll().len(), 2, "the next poll may start");
    // A failed pending read sends nothing and lets the next poll run.
    let more = notices.reply(
        Then::Pending,
        Err(json!("down")),
        &mut banners,
        0.0,
        T0,
        false,
    );
    assert!(more.is_empty());
    assert_eq!(notices.poll().len(), 2);
}

#[test]
fn pending_goes_to_the_desktop_only_while_the_window_is_away() {
    let pending = || Ok(json!({"notifications": [host("a", "event", "Ready", "", Value::Null)]}));
    let ops = |more: &[Request]| more.iter().map(|r| r.op).collect::<Vec<_>>();
    let mut notices = Notices::default();
    let mut banners = Banners::default();
    notices.poll();
    let shown = notices.reply(Then::Pending, pending(), &mut banners, 0.0, T0, false);
    assert_eq!(
        ops(&shown),
        ["notifications.presented"],
        "a shown window banners only"
    );
    notices.poll();
    notices.desktop = true;
    let away = notices.reply(Then::Pending, pending(), &mut banners, 0.0, T0, false);
    assert_eq!(
        ops(&away),
        ["notifications.desktop", "notifications.presented"]
    );
    assert_eq!(
        away[0].payload["notifications"][0]["id"],
        json!("a"),
        "the desktop gets the pending notes themselves"
    );
    assert_eq!(away[1].payload, json!({"ids": ["a"]}));
}

#[test]
fn the_list_drops_what_the_host_resolved_or_no_longer_lists_and_keeps_old_events() {
    let mut banners = banners_with(&[
        host("e", "event", "Event", "", Value::Null),
        host("n", "needs_owner", "Needs", "", Value::Null),
        host("r", "event", "Resolved", "", Value::Null),
    ]);
    assert_eq!(banners.needs_you(), 1);
    let mut resolved = host("r", "event", "Resolved", "", Value::Null);
    resolved["resolved"] = json!(true);
    let mut presented = host("p", "needs_owner", "Shown on the desktop", "", Value::Null);
    presented["presented"] = json!(true);
    let mut notices = Notices::default();
    notices.reply(
        Then::Listed,
        Ok(json!({"notifications": [resolved, presented]})),
        &mut banners,
        0.0,
        T0,
        false,
    );
    let ids: Vec<&str> = banners.items.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["host-p", "host-e"]);
    assert_eq!(banners.needs_you(), 1);
}

#[test]
fn dismiss_tells_the_host_and_clear_all_keeps_needs_you() {
    let mut banners = banners_with(&[
        host("e", "event", "Event", "", Value::Null),
        host("n", "needs_owner", "Needs", "", Value::Null),
    ]);
    assert_eq!(
        dismiss(&mut banners, "host-n", T0, false),
        None,
        "needs-you stays"
    );
    let request = dismiss(&mut banners, "host-e", T0, false).expect("the host is told");
    assert_eq!(
        (request.op, request.payload),
        ("notifications.dismiss", json!({"id": "e"}))
    );
    assert_eq!(banners.items.len(), 1);
    banners.add("Local", Severity::Info, None, T0, false);
    let local = banners.items[0].id.clone();
    assert_eq!(
        dismiss(&mut banners, &local, T0, false),
        None,
        "a local event"
    );
    banners.add("Again", Severity::Info, None, T0, false);
    banners.clear(T0, false);
    assert_eq!(banners.items.len(), 1);
    assert_eq!(banners.items[0].kind, Kind::NeedsOwner);
}

#[test]
fn taking_an_action_dismisses_an_event_and_says_where_to_go() {
    let mut banners = banners_with(&[
        host(
            "g",
            "event",
            "Ready",
            "",
            json!({"kind": "open_game", "target": "steam:620"}),
        ),
        host(
            "x",
            "event",
            "Update",
            "",
            json!({"kind": "extension_update",
                "target": {"id": "rpcs3", "tag": "v2", "version": "2", "agreed": {"any": 1}}}),
        ),
        host(
            "p",
            "needs_owner",
            "Join request",
            "",
            json!({"kind": "group_join",
                "target": "0123456789abcdef0123456789abcdef"}),
        ),
    ]);
    let taken = take_action(&mut banners, "host-g", None, T0, false);
    assert_eq!(taken.open, Open::Game("steam:620".into()));
    assert!(taken.closes);
    assert_eq!(taken.requests[0].op, "notifications.dismiss");
    assert!(
        banners.items.iter().all(|t| t.id != "host-g"),
        "the event left"
    );

    let taken = take_action(&mut banners, "host-x", None, T0, false);
    assert_eq!(taken.open, Open::Downloads);
    assert_eq!(
        (taken.requests[0].op, &taken.requests[0].payload),
        (
            "extensions.install_release",
            &json!({"hostId": "local", "id": "rpcs3", "tag": "v2", "agreed": {"any": 1},
                "confirmRunsAsUser": true})
        )
    );
    assert!(
        banners.items.iter().any(|t| t.id == "host-x"),
        "an update leaves once installed"
    );

    let taken = take_action(&mut banners, "host-p", None, T0, false);
    let request = "0123456789abcdef0123456789abcdef".to_owned();
    assert_eq!(taken.open, Open::Join(request));
    assert!(
        taken.requests.is_empty(),
        "needs-you waits for the host to resolve it"
    );
    assert_eq!(banners.needs_you(), 1);
}

#[test]
fn controller_try_validates_the_game_and_leaves_the_item_until_success() {
    let target = json!({"game":"example:1","kind":"dualsense"});
    let action = json!({"kind":"try_controller","target":target});
    assert_eq!(
        action_label(Language::En, &host_action(&action).unwrap()),
        "Try DualSense"
    );
    assert!(
        host_action(&json!({"kind":"try_controller","target":{"game":"bad/path","kind":"xbox"}}))
            .is_none()
    );
    let mut b = banners_with(&[host("t", "event", "Try", "", action)]);
    let taken = take_action(&mut b, "host-t", None, T0, false);
    assert_eq!(taken.requests[0].op, "controllers.try");
    assert_eq!(taken.requests[0].payload, target);
    assert_eq!(b.items.len(), 1);
}

#[test]
fn a_question_follows_its_record_never_the_hosts_notification() {
    use crate::state::asks::{Asks, testing};
    let ask = testing::served("a1", None, "toast", testing::yes_no());
    let mut notice = host(
        "n1",
        "needs_owner",
        "Sample question",
        "",
        json!({"kind": "ask", "target": "a1"}),
    );
    notice["key"] = json!("ask:a1");
    let mut banners = banners_with(&[notice.clone()]);
    assert!(banners.items.is_empty(), "known by its key");
    let mut asks = Asks::default();
    asks.noticed(&json!({"notifications": [notice]}));
    asks.listed("local", 0, &Ok(json!({"asks": [ask]})), None);
    let shown = |asks: &mut Asks| asks.take_toasts().unwrap();
    banners.sync_asks(shown(&mut asks), T0, false);
    banners.present("ask-local-a1", T0, false);
    assert_eq!(banners.visible().len(), 1);
    // The host's list neither removes nor repeats it, and X only puts the toast away.
    banners.sync_host(&[], 1., T0, false);
    assert_eq!(banners.items.len(), 1);
    assert_eq!(dismiss(&mut banners, "ask-local-a1", T0, false), None);
    assert_eq!((banners.visible().len(), banners.needs_you()), (0, 1));
    asks.listed("local", 0, &Ok(json!({"asks": []})), None);
    banners.sync_asks(shown(&mut asks), T0, false);
    assert!(banners.items.is_empty());
}

#[test]
fn questions_lead_the_list_the_newest_first() {
    let join = json!({"kind": "group_join", "target": "0123456789abcdef0123456789abcdef"});
    let mut banners = Banners::default();
    for (id, time, action) in [("join", 1., join), ("other", 9., Value::Null)] {
        let row = host(id, "needs_owner", id, "", action);
        banners.add_host(&row, false, time, T0, false);
    }
    banners.add_host(
        &host("event", "event", "e", "", Value::Null),
        false,
        99.,
        T0,
        false,
    );
    let order: Vec<_> = list_order(&banners.items)
        .iter()
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(order, ["host-join", "host-other", "host-event"]);
}

/// An offer the host had no word for: the button opens the extension's page and sends nothing.
#[test]
fn an_update_without_agreed_opens_its_page_and_installs_nothing() {
    let offer = |agreed: Value| {
        host_action(&json!({"kind": "extension_update",
            "target": {"id": "rpcs3", "tag": "v2", "version": "2", "agreed": agreed}}))
        .unwrap()
    };
    let label = |agreed| action_label(Language::En, &offer(agreed));
    assert_eq!(label(json!(null)), "Open");
    assert_eq!(label(json!({"any": 1})), "Download");
    let mut banners = banners_with(&[host(
        "x",
        "event",
        "Update",
        "",
        json!({"kind": "extension_update",
            "target": {"id": "rpcs3", "tag": "v2", "version": "2", "agreed": null}}),
    )]);
    let taken = take_action(&mut banners, "host-x", None, T0, false);
    assert_eq!(taken.open, Open::Extension("rpcs3".into()));
    assert!(taken.requests.is_empty() && taken.closes);
}
