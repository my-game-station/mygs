use super::{
    Event,
    collect::{Collect, Snapshot},
};
use crate::app::{App, Message, Section};
use crate::input::InputMode;
use crate::state::{banners::Severity, downloads::Then};
use crate::views::{downloads, library, settings};
use accesskit::{Action, ActionRequest, Live, Node, NodeId, Role, TreeId};
use iced::advanced::{
    Layout, layout,
    renderer::Headless,
    widget::{Tree, operation},
};
use serde_json::json;

fn app() -> App {
    let mut app = App::default();
    app.accessibility.title = "MyGS";
    app.window_size = crate::window::SIZE;
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"language":"en","view":"grid","reducedMotion":true,"sounds":true,"soundVolume":70},
        "localAvailable":true,"profiles":[]
    }))));
    let _ = app.update(Message::Library(library::Msg::Read(
        "local".into(),
        Ok(json!({"online":true,"games":[
            {"id":"fixture:portal","title":"Portal","source":"test","installed":true}
        ]})),
    )));
    app.accessibility.activate(true);
    app
}

pub(crate) fn collect_view<M: Clone + Send + 'static>(
    mut view: iced::Element<'_, M>,
    size: iced::Size,
) -> Collect<M> {
    let renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        crate::tokens::FONT,
        iced::Pixels(crate::tokens::TYPE_16),
        Some("tiny-skia"),
    ))
    .unwrap();
    let mut widget = Tree::new(&view);
    let bounds = layout::Limits::new(iced::Size::ZERO, size);
    let layout = view.as_widget_mut().layout(&mut widget, &renderer, &bounds);
    let mut collect = Collect::default();
    view.as_widget_mut().operate(
        &mut widget,
        Layout::new(&layout),
        &renderer,
        &mut operation::black_box(&mut collect),
    );
    collect
}

/// What the current view says: every label and value in its tree.
pub(crate) fn labels(app: &App) -> Vec<String> {
    let collect = collect_view(app.view_with_accessibility(true), app.window_size);
    let tree = collect.snapshot("MyGS", "labels", None, None, "", 1.).tree;
    // Without the mark that turns an Arabic line round.
    let plain = |w: &str| w.trim_start_matches('\u{200f}').to_owned();
    let words = |n: &Node| [n.label(), n.value()].map(|w| w.map(plain));
    tree.nodes
        .iter()
        .flat_map(|(_, n)| words(n))
        .flatten()
        .collect()
}

/// Whether the control with this name can be pressed.
pub(crate) fn pressable(app: &App, name: &str) -> bool {
    let collect = collect_view(app.view_with_accessibility(true), app.window_size);
    let tree = collect
        .snapshot("MyGS", "pressable", None, None, "", 1.)
        .tree;
    let mut nodes = tree.nodes.iter().map(|(_, node)| node);
    let found = nodes.find(|n| n.role() == Role::Button && n.label() == Some(name));
    !found.unwrap_or_else(|| panic!("no {name}")).is_disabled()
}

fn snapshot(app: &mut App) -> Snapshot {
    let collect = collect_view(app.view(), app.window_size);
    let snapshot = collect.snapshot(
        "MyGS",
        "fixture",
        app.focus.focused.as_deref(),
        app.accessibility.focus,
        &app.status_line(),
        1.,
    );
    let _ = app.accessibility.publish(Snapshot {
        tree: snapshot.tree.clone(),
        targets: snapshot.targets.clone(),
    });
    snapshot
}

fn node<'a>(snapshot: &'a Snapshot, role: Role, label: &str) -> (NodeId, &'a Node) {
    snapshot
        .tree
        .nodes
        .iter()
        .find(|(_, n)| {
            n.role() == role && n.label().or_else(|| n.value()).unwrap_or_default() == label
        })
        .map(|(id, n)| (*id, n))
        .unwrap_or_else(|| {
            panic!(
                "Missing {role:?} {label}: {:?}",
                snapshot
                    .tree
                    .nodes
                    .iter()
                    .filter_map(|(_, n)| Some((n.role(), n.label()?)))
                    .collect::<Vec<_>>()
            )
        })
}

fn send(app: &mut App, target_node: NodeId, action: Action) {
    let _ = app.update(Message::Accessibility(Event::Action(ActionRequest {
        action,
        target_node,
        target_tree: TreeId::ROOT,
        data: None,
    })));
}

#[test]
fn the_library_search_is_worded_in_arabic() {
    let mut app = app();
    app.language = crate::i18n::Language::Ar;
    node(&snapshot(&mut app), Role::SearchInput, "ابحث عن لعبة");
}

#[test]
fn library_game_settings_and_devices_publish_their_visible_controls() {
    let mut app = app();
    let library = snapshot(&mut app);
    node(&library, Role::Window, "MyGS");
    node(&library, Role::Navigation, "");
    node(&library, Role::Main, "Library");
    assert_eq!(
        node(&library, Role::Tab, "Library").1.is_selected(),
        Some(true)
    );
    node(&library, Role::SearchInput, "Search games");
    let (tile, _) = node(&library, Role::Button, "Portal");
    send(&mut app, tile, Action::Click);
    let game = snapshot(&mut app);
    node(&game, Role::Heading, "Portal");
    assert!(app.route.selected.is_some());
    let _ = app.update(Message::Open(Section::Settings));
    let home = snapshot(&mut app);
    let (appearance, _) = node(&home, Role::Button, "Appearance");
    send(&mut app, appearance, Action::Click);
    crate::views::settings::serve(&mut app, &json!({}));
    let category = snapshot(&mut app);
    assert_eq!(app.settings_page.category, Some("Appearance"));
    assert!(
        category
            .tree
            .nodes
            .iter()
            .any(|(_, n)| n.role() == Role::Switch && n.toggled().is_some())
    );
    let _ = app.update(Message::Open(Section::Devices));
    let devices = snapshot(&mut app);
    node(&devices, Role::Main, "Devices");
    node(&devices, Role::Heading, "Devices");
}

#[test]
fn devices_publish_group_controls() {
    let mut app = app();
    app.library.local_available = true;
    let _ = app.update(Message::Open(Section::Devices));
    let _ = app.update(Message::Devices(crate::views::devices::Msg::Status(Ok(
        serde_json::json!({
            "me": {"id": "me", "name": "GamingPc"},
            "group": {"id": "g", "name": "Home", "members": [
                {"id": "me", "name": "GamingPc", "kind": "computer", "online": true, "this": true},
                {"id": "den", "name": "Den", "kind": "computer", "online": true},
            ]},
            "incoming": [], "outgoing": null, "offline": false,
        }),
    ))));
    let devices = snapshot(&mut app);
    for label in ["Add device", "More actions", "Den"] {
        let (_, button) = node(&devices, Role::Button, label);
        assert!(button.supports_action(Action::Click), "{label}");
    }
}

#[test]
fn focus_changes_and_the_download_dialog_excludes_the_background() {
    let mut app = app();
    let _ = app.update(Message::Open(Section::Downloads));
    let downloads = snapshot(&mut app);
    let (library, _) = node(&downloads, Role::Tab, "Library");
    // The app had just moved the focus: what the person points at now counts at once.
    app.focus.displaced = Some(std::time::Instant::now());
    send(&mut app, library, Action::Focus);
    assert!(app.focus.displaced.is_none());
    assert_eq!(snapshot(&mut app).tree.focus, library);
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_ne!(snapshot(&mut app).tree.focus, library);
    app.route.modal = downloads::ASK_CLEAR.into();
    let dialog = snapshot(&mut app);
    let (_, dialog_node) = dialog
        .tree
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Role::Dialog)
        .unwrap();
    assert!(dialog_node.is_modal());
    assert!(
        dialog_node
            .label()
            .is_some_and(|name| name == "Delete downloaded files?")
    );
    assert!(!dialog.tree.nodes.iter().any(|(_, n)| n.role() == Role::Tab));
    send(&mut app, library, Action::Click);
    assert_eq!(app.route.section, Section::Downloads);
}

#[test]
fn job_progress_notifications_and_errors_are_live() {
    let mut app = app();
    let _ = app.update(Message::Open(Section::Downloads));
    let update_jobs = |app: &mut App, done: u32| {
        let _ = app.update(Message::Downloads(downloads::Msg::Reply(
            Then::Listed("local".into()),
            Ok(json!({"jobs":[{"id":"j","kind":"download","title":"Portal","phase":{"state":"running"},
                "progress":{"done":done,"total":100}}]})),
        )));
    };
    update_jobs(&mut app, 25);
    let first = snapshot(&mut app);
    let progress = |s: &Snapshot, percent: f64| {
        let (id, n) = s
            .tree
            .nodes
            .iter()
            .find(|(_, n)| {
                n.role() == Role::ProgressIndicator && n.numeric_value() == Some(percent)
            })
            .expect("download progress value");
        assert_eq!(n.live(), Some(Live::Polite));
        *id
    };
    let id = progress(&first, 25.);
    update_jobs(&mut app, 50);
    app.notify("Fixture notification", Severity::Info, None);
    app.downloads.action_error = Some("Fixture error".into());
    let next = snapshot(&mut app);
    assert_eq!(progress(&next, 50.), id);
    assert_eq!(
        node(&next, Role::Status, "Fixture notification").1.live(),
        Some(Live::Polite)
    );
    assert_eq!(
        node(&next, Role::Alert, "Fixture error").1.live(),
        Some(Live::Assertive)
    );
}

#[test]
fn adjustment_uses_the_same_setting_message_and_password_values_are_private() {
    let mut app = app();
    let _ = app.update(Message::Open(Section::Settings));
    let _ = app.update(Message::Settings(settings::Msg::Press(
        "settings:cat:Appearance".into(),
    )));
    settings::serve(&mut app, &json!({}));
    let before = snapshot(&mut app);
    let (id, _) = before
        .tree
        .nodes
        .iter()
        .find(|(_, n)| {
            n.supports_action(Action::Increment)
                && n.label()
                    .is_some_and(|s| s.to_ascii_lowercase().contains("volume"))
        })
        .expect("volume adjust");
    let target = &before.targets[id];
    assert!(matches!(&target.actions.as_ref().unwrap().increment,
        Some(Message::Settings(settings::Msg::Step(key, 1))) if key == "appearance.sound_volume"));
    assert!(matches!(&target.actions.as_ref().unwrap().decrement,
        Some(Message::Settings(settings::Msg::Step(key, -1))) if key == "appearance.sound_volume"));
    super::enable_view(true);
    let password = crate::ui::field::text_row::<Message>(
        "Password".into(),
        crate::ui::field::input("", "fixture private", false, crate::tokens::DARK).secure(true),
        None,
        "",
        false,
        false,
        crate::tokens::DARK,
    );
    super::enable_view(false);
    let tree =
        collect_view(password, app.window_size).snapshot("MyGS", "password", None, None, "", 1.);
    let (_, password) = node(&tree, Role::PasswordInput, "Password");
    assert_eq!(password.value(), None);
}

#[test]
fn launch_announces_the_current_stage() {
    let mut app = app();
    let key = app.library.games[0].key();
    let _ = app.update(Message::Library(library::Msg::Open(key.clone())));
    let launch = crate::state::launch::start_launch(&key, None);
    let (line, _) = crate::state::launch::status_line(&launch);
    app.game.launch = Some(launch);
    let first = snapshot(&mut app);
    let (id, launch) = node(&first, Role::Status, &format!("Portal: {line}"));
    assert_eq!(launch.live(), Some(Live::Polite));
    let next = crate::state::launch::advance(
        app.game.launch.as_ref().unwrap(),
        &json!({"phase":"starting"}),
    );
    let (next_line, _) = crate::state::launch::status_line(&next.caught_up());
    assert_ne!(line, next_line);
    app.game.launch = Some(next);
    let second = snapshot(&mut app);
    assert_eq!(
        node(&second, Role::Status, &format!("Portal: {next_line}")).0,
        id
    );
}

#[test]
fn a_hidden_control_cannot_replace_the_visible_controls_action() {
    use super::{Actions, Spec, control};
    let hidden = control(
        iced::widget::text("Hidden").into(),
        Some((
            Spec {
                hidden: true,
                ..Spec::button("Hidden", true)
            },
            Actions::click(Some(Message::Open(Section::Settings))),
        )),
    );
    let visible = control(
        hidden,
        Some((
            Spec::button("Open Library", true),
            Actions::click(Some(Message::Open(Section::Library))),
        )),
    );
    let snapshot =
        collect_view(visible, crate::window::SIZE).snapshot("MyGS", "fixture", None, None, "", 1.);
    let (id, _) = node(&snapshot, Role::Button, "Open Library");
    assert_eq!(snapshot.targets.len(), 1);
    assert!(matches!(
        snapshot.targets[&id].actions.as_ref().unwrap().click,
        Some(Message::Open(Section::Library))
    ));
}

#[test]
#[ignore = "desktop"]
fn atspi_requests_and_accepts_the_window_tree() {
    // The fixture supplies both bus addresses and launches a private registry.
    assert_eq!(std::env::var("MYGS_PRIVATE_ATSPI_TEST").as_deref(), Ok("1"));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut app = app();
    app.accessibility.connect(sender, true);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let event = runtime
        .block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), receiver.recv()).await
        })
        .expect("AT-SPI activation")
        .expect("adapter channel");
    assert!(matches!(event, Event::Activate));
    let tree = snapshot(&mut app);
    node(&tree, Role::Window, "MyGS");

    fn call(bus: &str, path: &str, method: &str, args: &[&str]) -> Option<String> {
        let output = std::process::Command::new("gdbus")
            .args([
                "call",
                "--session",
                "--timeout",
                "1",
                "--dest",
                bus,
                "--object-path",
                path,
                "--method",
                method,
            ])
            .args(args)
            .output()
            .expect("gdbus from the private session fixture");
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }
    const DESKTOP: &str = "/org/a11y/atspi/accessible/root";
    const CHILDREN: &str = "org.a11y.atspi.Accessible.GetChildren";
    let window_is_registered = || {
        let applications = call("org.a11y.atspi.Registry", DESKTOP, CHILDREN, &[])?;
        let bus = applications.split('\'').nth(1)?;
        let windows = call(bus, DESKTOP, CHILDREN, &[])?;
        let window = windows.split('\'').nth(3)?;
        call(
            bus,
            window,
            "org.freedesktop.DBus.Properties.Get",
            &["org.a11y.atspi.Accessible", "Name"],
        )
    };
    for _ in 0..20 {
        if window_is_registered().is_some_and(|name| name.contains("'MyGS'")) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("The AT-SPI registry did not expose the MyGS window");
}

fn valid_tree<M>(snapshot: &Snapshot<M>) {
    let nodes: std::collections::HashMap<_, _> = snapshot
        .tree
        .nodes
        .iter()
        .map(|(id, node)| (*id, node))
        .collect();
    assert_eq!(
        nodes.len(),
        snapshot.tree.nodes.len(),
        "unique semantic IDs"
    );
    assert!(nodes.contains_key(&snapshot.tree.focus), "reachable focus");
    for (id, node) in &nodes {
        for child in node.children() {
            assert!(nodes.contains_key(child), "missing child for {id:?}");
        }
        if node.supports_action(Action::Focus) || node.supports_action(Action::Click) {
            assert!(node.label().is_some_and(|label| !label.trim().is_empty()));
            assert!(!node.is_disabled());
            assert!(snapshot.targets.contains_key(id));
        }
    }
}

#[test]
fn every_settings_category_keeps_named_controls_and_selected_navigation() {
    for (category, _) in crate::state::settings::CATEGORIES {
        let mut app = app();
        drop(app.update(Message::Open(Section::Settings)));
        drop(app.update(Message::Settings(settings::Msg::Press(format!(
            "settings:cat:{category}"
        )))));
        let tree = snapshot(&mut app);
        valid_tree(&tree);
        assert_eq!(app.settings_page.category, Some(category));
        node(&tree, Role::Main, "Settings");
        assert!(
            tree.tree
                .nodes
                .iter()
                .any(|(_, n)| n.is_selected() == Some(true)
                    && n.supports_action(Action::Focus)
                    && n.role() != Role::Tab),
            "{category}"
        );
    }
}

#[test]
fn web_sign_in_exposes_a_single_prompt_and_the_epic_logo_and_disclaimer() {
    use crate::state::stores::Then;
    use crate::views::settings::accounts::{
        Msg,
        tests::{app, reply},
    };

    for (store, name) in [
        ("epic", "Epic Games"),
        ("gog", "GOG"),
        ("amazon", "Amazon Games"),
    ] {
        let mut app = app();
        app.accessibility.activate(true);
        app.window_size = crate::window::SIZE;
        reply(
            &mut app,
            Then::List,
            json!({"stores":[{
                "identity":{"id":store,"name":name,"icon":format!("/sources/{}.svg", if store == "epic" {"epicgames"} else {store})},
                "capabilities":{"supported":["account"]}
            }]}),
        );
        reply(
            &mut app,
            Then::Account(store.into()),
            json!({"state":"signed_out"}),
        );
        drop(app.update(Message::Accounts(Msg::Press(format!(
            "accounts:pick:{store}"
        )))));
        let revision = app.accounts.stores.revision();
        reply(
            &mut app,
            Then::Step(store.into(), revision),
            json!({"step":"web_page"}),
        );

        let tree = snapshot(&mut app);
        valid_tree(&tree);
        let (open, _) = node(&tree, Role::Button, &format!("Open {name} window"));
        assert_eq!(tree.tree.focus, open);
        for label in ["Consent", "Sign in", "Code", "Open window", "Waiting"] {
            assert!(
                !tree
                    .tree
                    .nodes
                    .iter()
                    .any(|(_, n)| n.value() == Some(label))
            );
        }
        assert!(
            !tree
                .tree
                .nodes
                .iter()
                .any(|(_, n)| n.role() == Role::TextInput)
        );
        if store == "epic" {
            node(&tree, Role::Image, "Epic Games Store");
            node(
                &tree,
                Role::Label,
                "MyGS is not an official Epic Games app.",
            );
        }
    }
}

#[test]
fn steam_guard_input_appears_only_on_the_hosts_code_request() {
    use crate::state::stores::Then;
    use crate::views::settings::accounts::{
        Msg,
        tests::{app, reply},
    };

    let mut app = app();
    app.accessibility.activate(true);
    app.window_size = crate::window::SIZE;
    reply(
        &mut app,
        Then::List,
        json!({"stores":[{
            "identity":{"id":"steam","name":"Steam"},
            "capabilities":{"supported":["account"]}
        }]}),
    );
    reply(
        &mut app,
        Then::Account("steam".into()),
        json!({"state":"signed_out"}),
    );
    drop(app.update(Message::Accounts(Msg::Press("accounts:pick:steam".into()))));
    for step in [
        json!({"step":"notice","text":"Review the Steam notice."}),
        json!({"step":"qr","payload":"fixture"}),
        json!({"step":"code","label":"Steam Guard code"}),
        json!({"step":"waiting","message":"Waiting for Steam"}),
    ] {
        let code = step["step"] == "code";
        let revision = app.accounts.stores.revision();
        reply(&mut app, Then::Step("steam".into(), revision), step);
        let tree = snapshot(&mut app);
        valid_tree(&tree);
        node(&tree, Role::Label, "Consent");
        node(&tree, Role::Label, "Sign in");
        assert!(
            !tree
                .tree
                .nodes
                .iter()
                .any(|(_, n)| n.value() == Some("Code"))
        );
        assert_eq!(
            tree.tree
                .nodes
                .iter()
                .any(|(_, n)| n.role() == Role::TextInput),
            code
        );
        if code {
            node(&tree, Role::TextInput, "Steam Guard code");
            node(&tree, Role::Status, "Steam asked for a Steam Guard code.");
        }
    }
}

#[test]
fn an_account_in_the_bar_says_whose_it_is_and_opens_its_menu() {
    use crate::state::stores::Then;
    use crate::views::settings::accounts::{
        MENU,
        tests::{bar, reply},
    };

    let mut app = bar();
    app.accessibility.activate(true);
    app.window_size = crate::window::SIZE;
    reply(
        &mut app,
        Then::Account("test".into()),
        json!({"state":"connected","name":"Fixture player"}),
    );
    let tree = snapshot(&mut app);
    valid_tree(&tree);
    let (account, _) = node(&tree, Role::Button, "Test Store · Fixture player");
    send(&mut app, account, Action::Click);
    assert_eq!(app.route.modal, MENU);
}

#[test]
fn every_game_panel_tab_is_named_and_uses_its_existing_action() {
    use crate::state::game_panel::{Panel, Tab};
    let mut app = app();
    let game = app.library.games[0].clone();
    drop(app.update(Message::Library(library::Msg::Open(game.key()))));
    let (panel, _) = Panel::open(&game, &serde_json::Value::Null);
    app.panel = Some(panel);
    let visible = app.panel.as_ref().unwrap().tabs();
    for tab in Tab::ALL {
        app.panel.as_mut().unwrap().tab = tab;
        app.focus.focus(tab.key());
        let tree = snapshot(&mut app);
        valid_tree(&tree);
        assert!(
            tree.tree
                .nodes
                .iter()
                .any(|(_, n)| n.role() == Role::Dialog && n.is_modal()),
            "{tab:?}"
        );
        assert!(
            !tree.tree.nodes.iter().any(|(_, n)| n.role() == Role::Main),
            "{tab:?}"
        );
        if visible.contains(&tab) {
            let (id, active) = node(&tree, Role::Tab, tab.label());
            assert_eq!(active.is_selected(), Some(true));
            assert_eq!(tree.tree.focus, id);
            assert!(matches!(
                tree.targets[&id].actions.as_ref().unwrap().click,
                Some(Message::Game(_))
            ));
        }
    }
}

#[test]
fn global_questions_have_a_name_and_cannot_reach_background_navigation() {
    use crate::state::dialogs::Dialog::*;
    let dialogs = [
        Shortcuts,
        Diagnostics {
            request: 1,
            preview: None,
        },
        License {
            index: 0,
            loaded: false,
            title: "Fixture license".into(),
            close: "Close".into(),
        },
        DownloadPrompt {
            game: "Portal".into(),
            host: "Fixture".into(),
        },
        ExtensionLauncher {
            key: "fixture".into(),
            extension: "fixture".into(),
            payload: json!({}),
            label: "Fixture launch".into(),
            detail: String::new(),
            danger: false,
        },
        CloseSession("Fixture".into()),
        ExitMygs,
        UnsavedExit { exit_mygs: true },
        Uninstall {
            game: "fixture".into(),
            title: "Portal".into(),
            size: None,
        },
        RemoveLocal {
            game: "fixture".into(),
            id: "fixture".into(),
            name: "Portal".into(),
        },
    ];
    for dialog in dialogs {
        let mut app = app();
        crate::views::dialogs::app::open(&mut app, dialog.clone());
        let tree = snapshot(&mut app);
        valid_tree(&tree);
        let modal = tree
            .tree
            .nodes
            .iter()
            // The App menu is a menu and not a dialog.
            .find(|(_, n)| n.is_modal() || n.role() == Role::Menu)
            .unwrap_or_else(|| panic!("missing modal for {dialog:?}"));
        assert!(modal.1.label().is_some_and(|label| !label.is_empty()));
        assert!(
            !tree
                .tree
                .nodes
                .iter()
                .any(|(_, n)| n.role() == Role::Navigation)
        );
    }
}

#[test]
fn the_menu_of_actions_is_read_as_one_menu_with_its_items() {
    let mut app = app();
    let key = app.library.titles()[0].key.clone();
    drop(app.update(Message::Library(library::Msg::Context(key))));
    let tree = snapshot(&mut app);
    valid_tree(&tree);
    let roles = |role| {
        tree.tree
            .nodes
            .iter()
            .filter(|(_, n)| n.role() == role)
            .count()
    };
    assert_eq!((roles(Role::Menu), roles(Role::Dialog)), (1, 0));
    node(&tree, Role::MenuItem, "Game details");
    assert_eq!(roles(Role::Navigation), 0, "the page is out of reach");
}

#[test]
fn shell_menu_filters_favorites_and_notifications_expose_their_controls() {
    let mut app = app();
    drop(app.update(Message::Library(crate::views::library::Msg::Favorites)));
    let favorites = snapshot(&mut app);
    let (_, only) = node(&favorites, Role::Button, "Favorites");
    assert_eq!(only.is_selected(), Some(true));
    drop(crate::palette::open(&mut app, false));
    let palette = snapshot(&mut app);
    valid_tree(&palette);
    node(
        &palette,
        Role::SearchInput,
        "Search games, settings and shortcuts",
    );
    crate::palette::close(&mut app);
    drop(app.update(Message::Library(library::Msg::Favorites)));
    drop(app.update(Message::Library(library::Msg::ToggleFilters)));
    let filters = snapshot(&mut app);
    node(&filters, Role::Button, "Close filters");
    valid_tree(&filters);
    drop(app.update(Message::Library(library::Msg::ToggleFilters)));
    app.notify("Fixture notification", Severity::Info, None);
    let notices = snapshot(&mut app);
    node(&notices, Role::Status, "Fixture notification");
    node(
        &notices,
        Role::Button,
        "Dismiss notification: Fixture notification",
    );
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "notifications"));
    let panel = snapshot(&mut app);
    valid_tree(&panel);
    node(&panel, Role::Dialog, "Notifications");
}

#[test]
fn game_information_announces_indexing_progress() {
    let mut app = app();
    drop(app.update(Message::Open(Section::Settings)));
    drop(app.update(Message::Settings(settings::Msg::Press(
        "settings:cat:Game information".into(),
    ))));
    app.settings_page.pages.metadata =
        Some(json!({"pass": {"running": true, "total": 12, "done": 4}}));
    let tree = snapshot(&mut app);
    assert_eq!(
        node(&tree, Role::Status, "Finding information · 4 of 12")
            .1
            .live(),
        Some(Live::Polite)
    );
}
