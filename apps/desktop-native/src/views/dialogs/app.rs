//! The app's own dialogs over the window (port of the `Dialogs.svelte` branches for
//! `shortcuts`, `exit-mygs`, `unsaved-exit`, `uninstall-game` and
//! `remove-local-game`). The model is `state/dialogs.rs`; `views/window.rs` draws it.
use super::question;
use crate::app::{App, Message};
use crate::bridge;
use crate::i18n::{t, tr, tr_with};
use crate::shell::chrome::Chrome;
use crate::state::dialogs::{Answer, Dialog};
use crate::state::launch::Failure;
use crate::state::menu::Item;
use crate::ui::dialog::{Hold, Kind};
use crate::views::window::{Part, Sheet};
use crate::views::{game as game_view, notifications as notifications_view};
use iced::Task;
use serde_json::{Value, json};

/// Every dialog name this module draws (`s.modal`).
pub const NAMES: &[&str] = &[
    "shortcuts",
    "diagnostics",
    "extension-launcher",
    "confirm-close-session",
    "download-prompt",
    "about-license",
    "exit-mygs",
    "unsaved-exit",
    "uninstall-game",
    "remove-local-game",
];

pub(super) const PREFIX: &str = "dialog:";

/// The open dialog, whether its answer runs, and its error line (`s.modalError`).
#[derive(Clone, Default)]
pub struct Dialogs {
    pub open: Option<Dialog>,
    pub busy: bool,
    pub error: Option<String>,
    /// Add game waits below with this focus, and is there again when the dialog closes.
    over: Option<Option<String>>,
}

#[derive(Clone, Debug)]
pub enum Msg {
    LicenseRead(usize),
    DiagnosticsPreview(u64, Result<Value, Value>),
    DiagnosticsExport(u64, Result<Value, Value>),
    /// `store.uninstall` answered for the game with this key.
    Uninstalled(String, Result<Value, Value>),
    /// The session of this host closed.
    Session(String, Result<Value, Value>),
    /// `game.saves.bring` answered for the game with this key and this folder.
    Brought(String, String, Result<Value, Value>),
    /// `local.remove` answered for the game with this key.
    Removed(String, Result<Value, Value>),
}

pub(super) fn key(choice: &str) -> String {
    format!("{PREFIX}{choice}")
}

pub fn owns(key: &str) -> bool {
    key.starts_with(PREFIX)
}

/// One of these dialogs is up.
pub fn is_open(app: &App) -> bool {
    app.dialogs
        .open
        .as_ref()
        .is_some_and(|d| app.route.modal == d.name())
}

/// Opens a dialog, or replaces the open one (focus still returns to what opened the first).
pub fn open(app: &mut App, dialog: Dialog) {
    if let Dialog::Uninstall { game, .. } = &dialog
        && app.game.uninstalling.contains(game)
    {
        return;
    }
    let over = if crate::views::library::add::active(app) {
        Some(app.focus.focused.clone())
    } else {
        app.dialogs.over.take()
    };
    if app.route.modal.is_empty() {
        let focused = app.focus.focused.clone();
        app.route.open_modal(dialog.name(), focused);
    } else {
        dialog.name().clone_into(&mut app.route.modal);
    }
    app.route.busy = false;
    app.dialogs = Dialogs {
        open: Some(dialog),
        over,
        ..Dialogs::default()
    };
    focus_initial(app);
}

/// Add game is done while a dialog stands over it: it does not come back when that closes.
pub fn nothing_below(app: &mut App) {
    app.dialogs.over = None;
}

pub(super) fn focus_initial(app: &mut App) {
    app.input.hovered = None;
    if let Some(dialog) = &app.dialogs.open {
        app.focus.focus(key(&dialog.initial(&app.family)));
    }
}

/// Follows the route: the router opens the app menu by name (`?`, Start), and Back closes a
/// dialog; focus then returns to what opened it.
pub fn sync(app: &mut App) {
    if let Some((game, host)) = app.game.download_prompt.take() {
        open(app, Dialog::DownloadPrompt { game, host });
    }
    if app.dialogs.open.is_none() && app.route.modal == "shortcuts" {
        open(app, Dialog::Shortcuts)
    }
    if app.dialogs.open.is_some() && !is_open(app) {
        let over = std::mem::take(&mut app.dialogs).over;
        if let Some(focus) = over.filter(|_| app.route.modal.is_empty()) {
            crate::views::library::add::MODAL.clone_into(&mut app.route.modal);
            app.focus.focused = focus;
            return;
        }
        if app.focus.focused.as_deref().is_some_and(owns) {
            let back = app
                .route
                .focus_before
                .take()
                .unwrap_or_else(|| app.route.section.focus_key());
            app.focus.focus(back);
        }
    }
}

/// What its window shows.
pub(crate) fn sheet(app: &App) -> Option<Sheet> {
    if !is_open(app) {
        return None;
    }
    let state = &app.dialogs;
    let dialog = state.open.as_ref()?;
    let mut view = dialog.view(&app.family, state.busy);
    let mut error = state.error.clone();
    let mut body: Vec<_> = view.lines.into_iter().map(Part::Line).collect();
    body.extend(view.menu.into_iter().map(|row| {
        let key = key(&row.key);
        Part::Action(Item { key, ..row })
    }));
    body.extend(view.shortcuts.into_iter().map(Part::Shortcut));
    match dialog {
        Dialog::Uninstall { game, title, .. } => {
            let host = game.split_once(':').map_or("local", |(host, _)| host);
            if host != "local" {
                let host = app.library.host_name(host);
                view.title = tr_with(
                    "Uninstall {title} from {host}?",
                    &[("title", title), ("host", &host)],
                );
            }
        }
        Dialog::Diagnostics { preview, .. } => match preview {
            Some((_, report)) => body.push(Part::Report(report.clone())),
            None if error.is_none() => body.push(Part::Waiting(tr("Preparing diagnostics").into())),
            None => {}
        },
        Dialog::License { index, loaded, .. } => {
            use crate::views::settings::about;
            if !loaded {
                body.push(Part::Waiting(t(app.language, "about.readingLicense")));
            } else if about::CREDITS.get(*index).is_none_or(|c| c.2.is_empty()) {
                error = Some(t(app.language, "about.licenseUnread"));
            } else {
                body.extend(
                    about::credits::notice(*index, app.language)
                        .into_iter()
                        .map(Part::Line),
                );
            }
        }
        Dialog::Question(window) => body.extend(question::parts(window)),
        _ => {}
    }
    // The open question closes even while its answer runs: that can take minutes.
    let runs = state.busy && !matches!(dialog, Dialog::Question(_));
    Some(Sheet {
        title: view.title,
        icon: view.icon,
        body,
        error,
        answers: view.choices,
        prefix: PREFIX,
        // Its first answer goes to the host.
        decides: matches!(dialog, Dialog::Question(_)),
        whose: match dialog {
            Dialog::Question(window) => crate::state::asks::toast_id(&window.ask.id),
            _ => String::new(),
        },
        hold: if runs { Hold::Runs } else { Hold::Free },
        kind: if *dialog == Dialog::Shortcuts {
            Kind::Menu
        } else {
            Kind::Plain
        },
        ..Default::default()
    })
}

/// A or Enter, or a click, on one of the dialog's buttons.
pub fn confirm(app: &mut App, focus_key: &str) -> Option<Task<Message>> {
    let choice = focus_key.strip_prefix(PREFIX)?;
    if !is_open(app) || app.dialogs.busy {
        return Some(Task::none());
    }
    if let Some(task) = question::confirm(app, focus_key) {
        return Some(task);
    }
    let answer = app.dialogs.open.as_ref()?.answer(choice)?;
    Some(run(app, answer))
}

pub(super) fn close(app: &mut App) -> Task<Message> {
    let outcome = app.route.close_modal();
    let task = app.apply(outcome);
    sync(app);
    task
}

pub fn diagnostics(app: &mut App) -> Task<Message> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let request = NEXT.fetch_add(1, Ordering::Relaxed);
    open(
        app,
        Dialog::Diagnostics {
            request,
            preview: None,
        },
    );
    Task::perform(
        bridge::call("app.diagnostics.preview", json!({})),
        move |result| Message::Dialogs(Msg::DiagnosticsPreview(request, result)),
    )
}

fn run(app: &mut App, answer: Answer) -> Task<Message> {
    match answer {
        Answer::Close => close(app),
        Answer::Exit { exit_mygs, flush } => {
            app.dialogs.busy = true;
            app.dialogs.error = None;
            app.route.busy = true;
            app.quit(exit_mygs, flush)
        }
        Answer::Ask(next) => {
            open(app, next);
            Task::none()
        }
        Answer::Open(section) => {
            leave(app);
            app.go(section);
            Task::none()
        }
        Answer::Notifications => {
            let before = app.route.focus_before.take();
            leave(app);
            notifications_view::show(app);
            app.route.focus_before = before;
            Task::none()
        }
        Answer::ExportDiagnostics(id) => {
            let Some(Dialog::Diagnostics { request, .. }) = &app.dialogs.open else {
                return Task::none();
            };
            let request = *request;
            app.dialogs.busy = true;
            app.dialogs.error = None;
            Task::perform(
                bridge::call("app.diagnostics.export", json!({"previewId":id})),
                move |result| Message::Dialogs(Msg::DiagnosticsExport(request, result)),
            )
        }
        Answer::Fullscreen => Task::done(Message::Chrome(Chrome::Fullscreen)),
        Answer::Download(game) => {
            let task = close(app);
            let job = app
                .library
                .games
                .iter()
                .find(|g| g.key() == game)
                .map_or_else(Task::none, |g| game_view::run(app.game.confirm_download(g)));
            Task::batch([task, job])
        }
        Answer::ExtensionLauncher(key, extension, payload) => {
            let task = close(app);
            Task::batch([
                task,
                game_view::extension::confirmed(app, &key, &extension, &payload),
            ])
        }
        Answer::CloseSession(host) => {
            app.dialogs.busy = true;
            app.route.busy = true;
            app.dialogs.error = None;
            Task::perform(
                bridge::call("session.close", json!({"hostId":host})),
                move |r| Message::Dialogs(Msg::Session(host.clone(), r)),
            )
        }
        Answer::Uninstall(game) => {
            let Some(g) = app.library.games.iter().find(|g| g.key() == game) else {
                return close(app);
            };
            let Some(job) = app.game.maintain(g, "uninstall").pop() else {
                let words = app.game.notice.take();
                let words =
                    words.map_or_else(|| tr("Could not uninstall this game.").into(), |n| n.0);
                failed(app, words);
                return Task::none();
            };
            app.dialogs.busy = true;
            app.route.busy = true;
            app.dialogs.error = None;
            Task::perform(bridge::call(job.op, job.payload), move |r| {
                Message::Dialogs(Msg::Uninstalled(game.clone(), r))
            })
        }
        Answer::Question(at) => question::answer(app, at),
        Answer::BringSaves {
            game,
            id,
            path,
            token,
        } => {
            app.dialogs.busy = true;
            app.dialogs.error = None;
            app.route.busy = true;
            let payload = json!({"game": id, "path": path, "token": token});
            Task::perform(bridge::call("game.saves.bring", payload), move |result| {
                Message::Dialogs(Msg::Brought(game.clone(), path.clone(), result))
            })
        }
        Answer::RemoveLocal { game, id } => {
            app.dialogs.busy = true;
            app.dialogs.error = None;
            app.route.busy = true;
            Task::perform(
                bridge::call("local.remove", json!({ "gameId": id })),
                move |result| Message::Dialogs(Msg::Removed(game.clone(), result)),
            )
        }
    }
}

/// The dialog goes without returning focus (the answer moves it elsewhere).
fn leave(app: &mut App) {
    app.route.modal.clear();
    app.route.focus_before = None;
    app.route.busy = false;
    app.dialogs = Dialogs::default();
}

/// An exit that did not leave: the dialog that ran it shows why and can be answered again.
pub fn exit_failed(app: &mut App, sentence: String) -> bool {
    if !is_open(app) {
        return false;
    }
    failed(app, sentence);
    true
}

/// The open dialog's answer failed: it says why, takes the next press again, and its first answer
/// has the focus, never the dangerous one that was pressed.
fn failed(app: &mut App, words: String) {
    app.dialogs.busy = false;
    app.route.busy = false;
    app.dialogs.error = Some(words);
    focus_initial(app);
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::DiagnosticsPreview(id, result) => {
            if let Some(Dialog::Diagnostics { request, preview }) = &mut app.dialogs.open
                && *request == id
            {
                *preview = result.ok().and_then(|v| {
                    Some((v["previewId"].as_str()?.into(), v["json"].as_str()?.into()))
                });
                if preview.is_none() {
                    app.dialogs.error = Some(tr("Could not prepare diagnostics").into());
                }
            }
            Task::none()
        }
        Msg::DiagnosticsExport(id, result) => {
            if matches!(&app.dialogs.open, Some(Dialog::Diagnostics { request, .. }) if *request == id)
            {
                app.dialogs.busy = false;
                match result {
                    Ok(v) if v["status"] == "saved" => {
                        app.game.notice = Some((tr("Diagnostics saved").into(), false));
                        return close(app);
                    }
                    Ok(v) if v["status"] == "cancelled" => {}
                    _ => {
                        app.dialogs.error = Some(
                            tr("Could not save diagnostics. Open a new preview to try again.")
                                .into(),
                        )
                    }
                }
            }
            Task::none()
        }
        Msg::LicenseRead(read) => {
            if let Some(Dialog::License { index, loaded, .. }) = &mut app.dialogs.open
                && *index == read
            {
                *loaded = true;
            }
            Task::none()
        }
        Msg::Session(host, result) => {
            let own = matches!(&app.dialogs.open,
                Some(Dialog::CloseSession(asked)) if *asked == host);
            settled(app, own, result.as_ref().err());
            if result.is_err() {
                return Task::none();
            }
            Task::batch([
                if own { close(app) } else { Task::none() },
                app.chrome(Chrome::Refresh),
                crate::views::notifications::update(app, crate::views::notifications::Msg::Monitor),
            ])
        }
        Msg::Uninstalled(game, result) => {
            let own = matches!(&app.dialogs.open,
                Some(Dialog::Uninstall { game: asked, .. }) if *asked == game);
            let gone = |e: &Value| Failure::from_error(e).code.as_deref() == Some("not-installed");
            let error = result.as_ref().err().filter(|e| !gone(e));
            settled(app, own, error);
            if error.is_some() {
                return Task::none();
            }
            let mut asked = Task::none();
            if let Ok(reply) = &result {
                if let Some(id) = reply["id"].as_str()
                    && let Some(g) = app.library.games.iter().find(|g| g.key() == game)
                {
                    app.downloads.uninstalling(game.clone(), &g.host_id, id);
                }
                // Saves not in the cloud: the second question comes at once.
                asked = question::after_uninstall(app, &game);
            } else {
                app.game.notice = Some((tr("Already uninstalled").into(), false));
            }
            Task::batch([
                if own { close(app) } else { Task::none() },
                app.chrome(Chrome::Refresh),
                crate::views::downloads::read(app),
                asked,
            ])
        }
        Msg::Brought(game, path, result) => {
            let own = matches!(&app.dialogs.open,
                Some(Dialog::BringSaves { game: asked, .. }) if *asked == game);
            let error = match result {
                Ok(reply) if reply["ok"] != false => None,
                Ok(error) | Err(error) => Some(error),
            };
            let Some(error) = error else {
                settled(app, own, None);
                app.game.notice = Some((tr("Saves brought over").into(), false));
                return if own { close(app) } else { Task::none() };
            };
            use game_view::bring_saves;
            if own && error["code"] == "saves-changed" {
                settled(app, own, None);
                let closed = close(app);
                let again = bring_saves::refused(app, &game, path, &error);
                return Task::batch([closed, again.unwrap_or_else(Task::none)]);
            }
            let words = bring_saves::words(app, &error);
            if own {
                failed(app, words);
            } else {
                app.game.notice = Some((words, true));
            }
            Task::none()
        }
        Msg::Removed(game, result) => {
            let own = matches!(&app.dialogs.open,
                Some(Dialog::RemoveLocal { game: asked, .. }) if *asked == game);
            settled(app, own, result.as_ref().err());
            if result.is_err() {
                return Task::none();
            }
            let task = if own { close(app) } else { Task::none() };
            // The page that showed it goes back to the Library (`confirmRemoveLocal`).
            if app.route.selected.as_deref() == Some(game.as_str()) {
                app.route.selected = None;
                app.screen_return = None;
            }
            let refresh = app.chrome(Chrome::Refresh);
            Task::batch([task, refresh])
        }
    }
}

/// A host answered what a dialog asked. Its `own` dialog takes the next press again, and shows
/// a failure with the focus back on its first answer. Another one that is open by now is left
/// alone, and the failure is told as a notification.
fn settled(app: &mut App, own: bool, error: Option<&Value>) {
    if own {
        app.dialogs.busy = false;
        app.route.busy = false;
    }
    let Some(error) = error else { return };
    let words = Failure::from_error(error).message;
    if own {
        failed(app, words);
    } else {
        app.notify(&words, crate::state::banners::Severity::Error, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::InputMode;
    use crate::state::exit::ExitOutcome;
    use crate::state::navigation::Section;
    use crate::views::game::Msg as GameMsg;
    use crate::views::library::Msg as LibraryMsg;

    fn app_with(games: Value) -> App {
        let mut app = App::default();
        let _ = app.update(Message::Bootstrapped(Ok(json!({
            "settings": {"view": "grid", "favorites": [], "hidden": []},
            "profiles": [],
            "localAvailable": true,
        }))));
        app.game.stores = vec![json!({
            "source": "steam",
            "identity": {"id": "steam", "name": "Steam"},
            "capabilities": {"supported": ["download", "update", "verify", "uninstall"]},
        })];
        app.game.stores_loaded = true;
        let _ = app.update(Message::Library(LibraryMsg::Read(
            "local".into(),
            Ok(json!({"online": true, "games": games})),
        )));
        app
    }

    fn nav(app: &mut App, action: &'static str) {
        let _ = app.update(Message::Navigate(InputMode::Controller, action));
    }

    fn press(app: &mut App, key: &str) {
        let _ = app.update(Message::Window(key.into()));
    }

    /// The game page's panel on Maintenance, focus on the row `act`.
    fn on_maintenance(app: &mut App, game: &str, act: &str) {
        let _ = app.update(Message::Library(LibraryMsg::Open(game.into())));
        nav(app, "menu");
        let _ = app.update(Message::Game(GameMsg::Press(
            "panel:tab:maintenance".into(),
        )));
        app.focus.focus(format!("panel:act:{act}"));
    }

    #[test]
    fn close_session_captures_the_selected_host_and_keeps_a_failure_open() {
        let mut app =
            app_with(json!([{"id":"steam:620","title":"Portal","source":"steam","running":true}]));
        let _ = app.update(Message::Library(LibraryMsg::Open("local:steam:620".into())));
        let _ = app.update(Message::Game(GameMsg::Press("game:close".into())));
        assert_eq!(app.dialogs.open, Some(Dialog::CloseSession("local".into())));
        assert_eq!(app.focus.focused.as_deref(), Some("dialog:cancel"));
        press(&mut app, "dialog:confirm");
        assert!(app.dialogs.busy);
        let _ = app.update(Message::Dialogs(Msg::Session(
            "local".into(),
            Err(json!({"code":"temporary","message":"Try again"})),
        )));
        assert!(app.dialogs.error.is_some() && !app.dialogs.busy);
        nav(&mut app, "back");
        assert!(app.route.modal.is_empty() && app.game.ask.is_none());
    }

    #[test]
    fn unknown_confirmations_cannot_close_a_session() {
        let mut app = app_with(json!([]));
        for name in ["forgot", "forget", "stop-host", "unknown"] {
            app.route.modal = name.into();
            sync(&mut app);
            assert!(!is_open(&app));
        }
        assert_eq!(Dialog::CloseSession(String::new()).answer("confirm"), None);
    }

    #[test]
    fn download_prompt_defaults_to_download_and_back_restores_the_opener() {
        let mut app = app_with(json!([]));
        let before = app.focus.focused.clone();
        app.game.download_prompt = Some(("deck:700".into(), "Deck".into()));
        sync(&mut app);
        assert_eq!(app.focus.focused.as_deref(), Some("dialog:download"));
        let d = app.dialogs.open.as_ref().unwrap();
        let v = d.view("generic", false);
        assert_eq!(v.title, "Download on Deck?");
        assert_eq!(v.choices[0].label, "Cancel");
        assert_eq!(
            d.answer("download"),
            Some(Answer::Download("deck:700".into()))
        );
        nav(&mut app, "back");
        assert_eq!(app.focus.focused, before);
        assert!(app.route.modal.is_empty());
    }

    #[test]
    fn uninstall_asks_over_the_panel_and_back_keeps_the_game_and_the_panel() {
        let mut app = app_with(json!([
            {"id": "steam:620", "title": "Portal 2", "source": "steam", "source_id": "620",
             "install_size": 1073741824u64},
        ]));
        on_maintenance(&mut app, "local:steam:620", "uninstall");
        nav(&mut app, "confirm");
        assert_eq!(app.route.modal, "uninstall-game");
        assert_eq!(
            app.focus.focused.as_deref(),
            Some("dialog:cancel"),
            "Cancel first"
        );
        let view = app.dialogs.open.as_ref().unwrap().view("generic", false);
        assert_eq!(view.lines[1], "Removes Portal 2 (1.0 GB).");
        // The pad stays in the dialog: Left and Right walk its two buttons only.
        nav(&mut app, "right");
        assert_eq!(app.focus.focused.as_deref(), Some("dialog:confirm"));
        nav(&mut app, "back");
        assert!(app.route.modal.is_empty());
        assert!(app.panel.is_some(), "Back closed only the dialog");
        assert_eq!(app.focus.focused.as_deref(), Some("panel:act:uninstall"));
        // Uninstall closes it and queues the job (the op is checked in `state::game_page`).
        nav(&mut app, "confirm");
        press(&mut app, "dialog:confirm");
        assert!(app.dialogs.busy);
        let _ = app.update(Message::Dialogs(Msg::Uninstalled(
            "local:steam:620".into(),
            Err(json!({"code":"storage","message":"No space"})),
        )));
        assert!(app.dialogs.error.is_some() && !app.dialogs.busy);
        assert_eq!(
            app.focus.focused.as_deref(),
            Some("dialog:cancel"),
            "a failure never leaves the pad on the red answer"
        );
        press(&mut app, "dialog:confirm");
        let _ = app.update(Message::Dialogs(Msg::Uninstalled(
            "local:steam:620".into(),
            Ok(json!({})),
        )));
        assert!(app.route.modal.is_empty() && app.dialogs.open.is_none());
        assert_eq!(app.focus.focused.as_deref(), Some("panel:act:uninstall"));
    }

    #[test]
    fn a_late_reply_leaves_another_dialog_alone() {
        let mut app = app_with(json!([
            {"id": "steam:620", "title": "Portal 2", "source": "steam", "source_id": "620"},
        ]));
        let failed = || Err(json!({"message": "No space"}));
        let replies = [
            Msg::Uninstalled("local:other".into(), Ok(json!({}))),
            Msg::Uninstalled("local:other".into(), failed()),
            Msg::Removed("local:other".into(), Ok(json!({}))),
            Msg::Removed("local:other".into(), failed()),
            Msg::Session("den".into(), Ok(json!({}))),
            Msg::Session("den".into(), failed()),
        ];
        for reply in replies {
            let asked = Dialog::Uninstall {
                game: "local:steam:620".into(),
                title: "Portal 2".into(),
                size: None,
            };
            open(&mut app, asked.clone());
            app.dialogs.busy = true;
            app.route.busy = true;
            let words = format!("{reply:?}");
            let _ = app.update(Message::Dialogs(reply));
            assert_eq!(app.dialogs.open, Some(asked), "{words}");
            assert!(app.dialogs.busy && app.route.busy, "{words}");
            assert!(app.dialogs.error.is_none(), "{words}");
        }
        let told = app.banners.items.iter().any(|t| t.message == "No space");
        assert!(told, "the failure is a notification");
    }

    #[test]
    fn remove_from_library_waits_for_the_host_and_shows_its_refusal_in_the_dialog() {
        let mut app = app_with(json!([
            {"id": "local:7", "title": "Doom", "source": "local"},
            {"id": "steam:620", "title": "Portal 2", "source": "steam", "source_id": "620"},
        ]));
        on_maintenance(&mut app, "local:local:7", "remove-local");
        nav(&mut app, "confirm");
        assert_eq!(app.route.modal, "remove-local-game");
        press(&mut app, "dialog:confirm");
        assert!(app.dialogs.busy && app.route.busy);
        nav(&mut app, "back");
        assert_eq!(
            app.route.modal, "remove-local-game",
            "it stays while the host works"
        );
        let _ = app.update(Message::Dialogs(Msg::Removed(
            "local:local:7".into(),
            Err(json!({"message": "The game is running"})),
        )));
        assert_eq!(app.dialogs.error.as_deref(), Some("The game is running"));
        assert!(!app.dialogs.busy);
        let _ = app.update(Message::Dialogs(Msg::Removed(
            "local:local:7".into(),
            Ok(json!({"ok": true})),
        )));
        assert!(app.route.modal.is_empty());
        assert_eq!(app.route.selected, None, "the page of a removed game goes");
        assert!(app.refreshing, "the library is read again");
        // A Steam game has no Remove from library.
        on_maintenance(&mut app, "local:steam:620", "uninstall");
        let rows = app
            .panel
            .as_ref()
            .map(|_| crate::views::game::layer_items(&app).unwrap().0)
            .unwrap();
        assert!(!rows.iter().any(|i| i.key == "panel:act:remove-local"));
    }

    #[test]
    fn exit_mygs_from_the_app_menu_asks_first_and_a_refusal_can_be_answered_again() {
        let mut app = App::default();
        nav(&mut app, "app-menu");
        press(&mut app, "dialog:exit-mygs");
        assert_eq!(app.route.modal, "exit-mygs");
        assert_eq!(app.focus.focused.as_deref(), Some("dialog:cancel"));
        press(&mut app, "dialog:confirm");
        assert!(app.dialogs.busy);
        // A bridge refusal shows in the dialog, which can be answered again.
        let _ = app.update(Message::Exited(Err(
            mygs_bridge::lifecycle::Failure::ManagementActive.value(),
        )));
        assert_eq!(app.route.modal, "exit-mygs");
        assert_eq!(
            app.dialogs.error.as_deref(),
            Some("Wait for host operations to finish")
        );
        assert_eq!(app.focus.focused.as_deref(), Some("dialog:cancel"));
        press(&mut app, "dialog:confirm");
        assert!(app.dialogs.busy && app.exit_mygs);
    }

    #[test]
    fn unsaved_changes_at_exit_ask_and_stay_returns() {
        let mut app = App::default();
        let _ = app.update(Message::Exited(Ok(ExitOutcome::Unsaved)));
        assert_eq!(app.route.modal, "unsaved-exit");
        assert_eq!(app.focus.focused.as_deref(), Some("dialog:stay"));
        press(&mut app, "dialog:stay");
        assert!(app.route.modal.is_empty() && app.dialogs.open.is_none());
    }

    #[test]
    fn the_app_menu_opens_downloads_and_notifications() {
        let mut app = App::default();
        nav(&mut app, "app-menu");
        press(&mut app, "dialog:downloads");
        assert!(app.route.modal.is_empty());
        assert_eq!(app.route.section, Section::Downloads);
        nav(&mut app, "app-menu");
        nav(&mut app, "down");
        assert_eq!(app.focus.focused.as_deref(), Some("dialog:notifications"));
        nav(&mut app, "confirm");
        assert_eq!(app.route.modal, "notifications");
    }

    #[test]
    fn switching_input_never_changes_the_dialog_layout() {
        let mut app = App::default();
        nav(&mut app, "app-menu");
        let boxes = |app: &App| crate::input::layout_boxes(app.window_view().unwrap());
        let pad = boxes(&app);
        let _ = app.update(Message::Input(InputMode::Mouse));
        let _ = app.update(Message::Hover("dialog:exit-mygs".into()));
        assert_eq!(pad, boxes(&app));
    }
}

#[test]
fn diagnostics_exports_only_the_current_preview_and_keeps_it_after_cancel() {
    let mut app = App::default();
    open(
        &mut app,
        Dialog::Diagnostics {
            request: 2,
            preview: None,
        },
    );
    let _ = update(
        &mut app,
        Msg::DiagnosticsPreview(1, Ok(json!({"previewId":"old","json":"old report"}))),
    );
    assert_eq!(app.dialogs.open.as_ref().unwrap().answer("export"), None);
    let _ = update(
        &mut app,
        Msg::DiagnosticsPreview(
            2,
            Ok(json!({"previewId":"current","json":"reviewed report"})),
        ),
    );
    assert_eq!(
        app.dialogs.open.as_ref().unwrap().answer("export"),
        Some(Answer::ExportDiagnostics("current".into()))
    );
    let _ = update(
        &mut app,
        Msg::DiagnosticsExport(2, Ok(json!({"status":"cancelled"}))),
    );
    assert!(is_open(&app));
    assert!(app.dialogs.error.is_none());
}
