//! The app's own dialogs: ports of the confirmations in `lib/dialogs.ts` (`exit-mygs`),
//! `views/dialogs/AppMenu.svelte`, `UnsavedExit.svelte`,
//! `UninstallGame.svelte` and `RemoveLocalGame.svelte`, with what each answer does.
//! The screens' own questions (Clear, Remove device, sign-in, take-over) stay with them.
use crate::i18n::{tr, tr_with};
use crate::state::asks::Window;
use crate::state::menu::Item;
use crate::state::navigation::Section;
use mygs_page::question::Role;

/// The keys of a question's answers: a question has at most four.
const ANSWERS: [&str; 4] = ["answer0", "answer1", "answer2", "answer3"];

#[derive(Clone, Debug, PartialEq)]
pub enum Dialog {
    /// The app menu: Downloads, Notifications, the shortcut list, Fullscreen, Exit MyGS.
    Shortcuts,
    Diagnostics {
        request: u64,
        preview: Option<(String, String)>,
    },
    License {
        index: usize,
        loaded: bool,
        title: String,
        close: String,
    },
    DownloadPrompt {
        game: String,
        host: String,
    },
    ExtensionLauncher {
        key: String,
        extension: String,
        payload: serde_json::Value,
        label: String,
        detail: String,
        danger: bool,
    },
    CloseSession(String),
    /// "Exit MyGS?": hosting, downloads and the tray stop.
    ExitMygs,
    UnsavedExit {
        exit_mygs: bool,
    },
    /// Uninstall a game of this host, by its key; `size` in bytes when known.
    Uninstall {
        game: String,
        title: String,
        size: Option<f64>,
    },
    /// A host's question.
    Question(Box<Window>),
    /// Where an uninstall kept the saves, so the owner can back them up.
    SavesKept {
        path: String,
    },
    /// Copy the saves found in `path` over to a recomp, in place of the `existing` ones.
    BringSaves {
        game: String,
        id: String,
        name: String,
        path: String,
        token: String,
        found: FoundSaves,
        existing: Option<FoundSaves>,
    },
    /// Remove a game the owner added from the library; its files stay.
    RemoveLocal {
        game: String,
        id: String,
        name: String,
    },
}

/// The saves the host found in one place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FoundSaves {
    files: usize,
    bytes: f64,
    /// Unix seconds.
    newest: f64,
}
impl FoundSaves {
    pub fn read(value: &serde_json::Value) -> Option<Self> {
        Some(Self {
            files: value["files"].as_u64()? as usize,
            bytes: value["bytes"].as_f64()?,
            newest: value["newest"].as_f64()?,
        })
    }
    /// How many, how large and how new, an old copy being the thing to notice.
    fn words(&self) -> String {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.map_or(self.newest, |now| now.as_secs_f64());
        let newest = crate::state::devices::ago_ms(
            crate::i18n::current(),
            self.newest * 1000.,
            now * 1000.,
            true,
        );
        [
            crate::i18n::count(self.files, "1 file", "{n} files"),
            crate::state::game_panel::format_bytes(self.bytes),
            tr_with("last changed {when}", &[("when", &newest)]),
        ]
        .join(" · ")
    }
}

/// One button of a dialog's action row, in the row's order.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub key: &'static str,
    pub label: String,
    pub danger: bool,
    /// Shown, never pressed or focused: another device may take it.
    pub locked: bool,
    /// It keeps its focus and takes no press: an answer is on its way.
    pub waits: bool,
    /// It can still come: its room is kept, so that no other answer moves when it does, and
    /// nothing is drawn or pressed there.
    pub comes: bool,
    /// Takes focus when the dialog opens, and is filled while no focus is shown: never a
    /// destructive choice when a safe one exists.
    pub initial: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub title: String,
    pub icon: Option<&'static str>,
    pub lines: Vec<String>,
    /// The app menu's shortcut list: what, then its keys.
    pub shortcuts: Vec<Shortcut>,
    /// The app menu's rows above the list; its first one has the focus.
    pub menu: Vec<Item>,
    pub choices: Vec<Choice>,
}

/// What an answer does; the app runs it (`views/dialogs`).
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// Cancel, Keep, Stay: the dialog closes and focus returns.
    Close,
    /// Leave the app: `exitMygs` flushes first, `finishExit` (`flush: false`) does not.
    Exit {
        exit_mygs: bool,
        flush: bool,
    },
    /// Another dialog replaces this one.
    Ask(Dialog),
    Open(Section),
    Notifications,
    ExportDiagnostics(String),
    Fullscreen,
    /// `store.uninstall` for the game with this key.
    Uninstall(String),
    /// The question's choice at this place.
    Question(usize),
    CloseSession(String),
    Download(String),
    ExtensionLauncher(String, String, serde_json::Value),
    /// `game.saves.bring` with what the host showed.
    BringSaves {
        game: String,
        id: String,
        path: String,
        token: String,
    },
    /// `local.remove` with the host's game id, then the library is read again.
    RemoveLocal {
        game: String,
        id: String,
    },
}

/// What it does, the keys, and the pad's buttons.
pub type Shortcut = (&'static str, String, &'static [crate::ui::hints::Control]);

/// The app menu's shortcut list, with this pad's button names.
pub fn shortcuts(family: &str) -> Vec<Shortcut> {
    use crate::ui::hints::{Control, Control::*, label};
    let pad = |c| label(family, c);
    let menu = if crate::ui::hints::playstation(family) {
        "Options"
    } else {
        "Start/Menu"
    };
    let line = |what, keys: String, pads: &'static [Control]| -> Shortcut { (what, keys, pads) };
    vec![
        line(tr("Move focus"), "↑ ↓ ← →".into(), &[]),
        line(tr("OK"), format!("Enter / {}", pad(Confirm)), &[Confirm]),
        line(tr("Back"), format!("Esc / {}", pad(Back)), &[Back]),
        line(tr("Search games"), "/".into(), &[]),
        line(tr("Filter & sort"), pad(More).into(), &[More]),
        line(
            tr("Game menu"),
            format!("Shift F10 / {}", pad(Search)),
            &[Search],
        ),
        line(
            tr("Main tabs"),
            format!("{} {}", pad(PrevTab), pad(NextTab)),
            &[PrevTab, NextTab],
        ),
        line(
            tr("Settings categories"),
            format!("{} {}", pad(PrevSettings), pad(NextSettings)),
            &[PrevSettings, NextSettings],
        ),
        line(tr("Fullscreen"), "F11".into(), &[]),
        line(tr("Shortcuts & app actions"), format!("? / {menu}"), &[]),
    ]
}

pub fn choice(key: &'static str, label: &str) -> Choice {
    Choice {
        key,
        label: label.to_owned(),
        danger: false,
        locked: false,
        waits: false,
        comes: false,
        initial: false,
    }
}

impl Choice {
    fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    fn initial(mut self) -> Self {
        self.initial = true;
        self
    }
}

/// A window's answers in their order: the safe one, the dangerous one in red, then the action.
/// The action is filled and focused, since it loses nothing; without one the safe answer is.
pub fn answers(safe: Choice, danger: Option<Choice>, action: Option<Choice>) -> Vec<Choice> {
    let safe = if action.is_some() {
        safe
    } else {
        safe.initial()
    };
    let action = action.map(|a| a.initial());
    [Some(safe), danger.map(Choice::danger), action]
        .into_iter()
        .flatten()
        .collect()
}

/// A plain question: what it says, its one action, and whether that loses something MyGS
/// cannot get back. Order, fill, red, first focus and "Cancel" follow from it.
fn question(title: String, lines: Vec<String>, action: Choice, loses: bool) -> View {
    let (danger, action) = if loses {
        (Some(action), None)
    } else {
        (None, Some(action))
    };
    View {
        title,
        lines,
        choices: answers(choice("cancel", tr("Cancel")), danger, action),
        ..View::default()
    }
}

impl Dialog {
    /// The web app's modal name (`s.modal`).
    pub fn name(&self) -> &'static str {
        match self {
            Dialog::Shortcuts => "shortcuts",
            Dialog::Diagnostics { .. } => "diagnostics",
            Dialog::License { .. } => "about-license",
            Dialog::DownloadPrompt { .. } => "download-prompt",
            Dialog::ExtensionLauncher { .. } => "extension-launcher",
            // Once the game page hands the question over, it must not draw its own duplicate.
            Dialog::CloseSession(_) => "confirm-close-session",
            Dialog::ExitMygs => "exit-mygs",
            Dialog::UnsavedExit { .. } => "unsaved-exit",
            Dialog::Uninstall { .. } => "uninstall-game",
            Dialog::Question(_) => "question",
            Dialog::SavesKept { .. } => "saves-kept",
            Dialog::BringSaves { .. } => "bring-saves",
            Dialog::RemoveLocal { .. } => "remove-local-game",
        }
    }

    /// What the dialog shows; `busy` while its answer runs.
    pub fn view(&self, family: &str, busy: bool) -> View {
        let mut view = View::default();
        let act =
            |label: &str, working: &str| choice("confirm", if busy { working } else { label });
        match self {
            Dialog::Shortcuts => {
                let row = |key: &str, label: &str, icon, opens| Item {
                    key: key.into(),
                    label: label.into(),
                    icon: Some(icon),
                    danger: false,
                    opens,
                };
                view.title = tr("App menu").into();
                view.menu = vec![
                    row("downloads", tr("Downloads"), "download", true),
                    row("notifications", tr("Notifications"), "bell", true),
                    row("fullscreen", tr("Fullscreen"), "maximize-2", false),
                    row("exit-mygs", tr("Exit MyGS"), "power", true),
                ];
                view.shortcuts = shortcuts(family);
            }
            Dialog::Diagnostics { preview, .. } => {
                view.title = tr("Diagnostics preview").into();
                view.choices = answers(choice("cancel", tr("Close")), None, None);
                // It comes late and stays grey until it is chosen.
                let export = if busy { tr("Saving…") } else { tr("Export") };
                view.choices.push(Choice {
                    comes: preview.is_none(),
                    ..choice("export", export)
                });
            }
            Dialog::License { title, close, .. } => {
                view.title.clone_from(title);
                view.choices = answers(choice("cancel", close), None, None);
            }
            Dialog::DownloadPrompt { host, .. } => {
                let title = tr_with("Download on {host}?", &[("host", &host)]);
                view = question(title, vec![], choice("download", tr("Download")), false);
            }
            Dialog::ExtensionLauncher {
                label,
                detail,
                danger,
                ..
            } => {
                let lines = Some(detail.clone()).filter(|detail| !detail.is_empty());
                let action = act(label, tr("Working…"));
                view = question(
                    format!("{label}?"),
                    lines.into_iter().collect(),
                    action,
                    *danger,
                );
            }
            Dialog::CloseSession(_) => {
                let lines = vec![
                    tr("The game on the host will close. Unsaved progress may be lost.").into(),
                ];
                let action = act(tr("Close game"), tr("Working…"));
                view = question(tr("Close this game?").into(), lines, action, true);
            }
            Dialog::ExitMygs => {
                let lines = vec![tr("Hosting, downloads and the tray stop.").into()];
                let action = act(tr("Exit MyGS"), tr("Working…"));
                view = question(tr("Exit MyGS?").into(), lines, action, true);
            }
            Dialog::UnsavedExit { .. } => {
                view.title = tr("Some changes were not saved").into();
                view.lines =
                    vec![tr("Stay to correct them, or discard unsaved changes and exit.").into()];
                let discard = choice("discard", tr("Discard and exit"));
                view.choices = answers(choice("stay", tr("Stay in MyGS")), Some(discard), None);
            }
            Dialog::Uninstall { title, size, .. } => {
                let lines = vec![
                    tr("Setup changes are lost. Mods and other files you added stay.").into(),
                    removal_line(title, *size),
                ];
                let label = if busy {
                    tr("Uninstalling…")
                } else {
                    tr("Uninstall")
                };
                let title = tr_with("Uninstall {title}?", &[("title", &title)]);
                view = question(title, lines, choice("confirm", label), true);
            }
            Dialog::Question(window) => {
                view.icon = window.dangerous().then_some("alert-circle");
                view.title.clone_from(&window.ask.question.title);
                view.lines = window.lines();
                let initial = window.initial();
                let choices = window.choices().iter().zip(ANSWERS).enumerate();
                view.choices = choices
                    .map(|(i, (c, key))| Choice {
                        danger: c.role == Role::Danger,
                        locked: c.locked,
                        waits: busy,
                        initial: initial == Some(i),
                        ..choice(key, &window.label(c))
                    })
                    .collect();
            }
            Dialog::SavesKept { path } => {
                view.title = tr("Saves kept").into();
                view.lines = vec![path.clone()];
                view.choices = answers(choice("cancel", tr("Close")), None, None);
            }
            Dialog::BringSaves {
                name,
                found,
                existing,
                ..
            } => {
                let mut lines = vec![found.words()];
                if let Some(old) = existing {
                    let vars: [(&str, &dyn std::fmt::Display); 1] = [("saves", &old.words())];
                    lines.push(tr_with("Replaces the saves there now: {saves}.", &vars));
                    lines.push(tr("They are backed up first.").into());
                }
                let title = tr_with("Bring these saves to {name}?", &[("name", &name)]);
                let bring = act(tr("Bring saves"), tr("Working…"));
                view = question(title, lines, bring, false);
            }
            Dialog::RemoveLocal { name, .. } => {
                view.title = tr("Remove from library").into();
                view.lines = vec![tr_with(
                    "Remove {name} from the library? The game files stay on disk.",
                    &[("name", &name)],
                )];
                let remove = act(tr("Remove"), tr("Removing…"));
                view.choices = answers(choice("cancel", tr("Keep")), Some(remove), None);
            }
        }
        view
    }

    /// The answer a choice gives; `None` for a key that is not one of its choices.
    pub fn answer(&self, key: &str) -> Option<Answer> {
        Some(match (self, key) {
            (_, "cancel") => Answer::Close,
            (
                Dialog::Diagnostics {
                    preview: Some((id, _)),
                    ..
                },
                "export",
            ) => Answer::ExportDiagnostics(id.clone()),
            (Dialog::Shortcuts, "downloads") => Answer::Open(Section::Downloads),
            (Dialog::Shortcuts, "notifications") => Answer::Notifications,
            (Dialog::Shortcuts, "fullscreen") => Answer::Fullscreen,
            (Dialog::Shortcuts, "exit-mygs") => Answer::Ask(Dialog::ExitMygs),
            (Dialog::DownloadPrompt { game, .. }, "download") => Answer::Download(game.clone()),
            (
                Dialog::ExtensionLauncher {
                    key,
                    extension,
                    payload,
                    ..
                },
                "confirm",
            ) => Answer::ExtensionLauncher(key.clone(), extension.clone(), payload.clone()),
            (Dialog::CloseSession(host), "confirm") if !host.is_empty() => {
                Answer::CloseSession(host.clone())
            }
            (Dialog::ExitMygs, "confirm") => Answer::Exit {
                exit_mygs: true,
                flush: true,
            },
            (Dialog::UnsavedExit { .. }, "stay") => Answer::Close,
            (Dialog::UnsavedExit { exit_mygs }, "discard") => Answer::Exit {
                exit_mygs: *exit_mygs,
                flush: false,
            },
            (Dialog::Uninstall { game, .. }, "confirm") => Answer::Uninstall(game.clone()),
            (Dialog::Question(window), key) => {
                let at = ANSWERS.iter().position(|k| *k == key)?;
                Answer::Question(window.choices().get(at).filter(|c| !c.locked).map(|_| at)?)
            }
            (
                Dialog::BringSaves {
                    game,
                    id,
                    path,
                    token,
                    ..
                },
                "confirm",
            ) => Answer::BringSaves {
                game: game.clone(),
                id: id.clone(),
                path: path.clone(),
                token: token.clone(),
            },
            (Dialog::RemoveLocal { game, id, .. }, "confirm") => Answer::RemoveLocal {
                game: game.clone(),
                id: id.clone(),
            },
            _ => return None,
        })
    }

    /// The choice that takes focus when the dialog opens.
    pub fn initial(&self, family: &str) -> String {
        let view = self.view(family, false);
        if let Dialog::Question(window) = self
            && window.initial().is_none()
        {
            return "close".into();
        }
        if let Some(first) = view.menu.first() {
            return first.key.clone();
        }
        let first = view.choices.iter().find(|c| c.initial);
        first
            .or(view.choices.first())
            .map_or("cancel", |c| c.key)
            .into()
    }
}

/// `removalLine`: what the dialog removes and how big it is.
pub fn removal_line(removes: &str, size: Option<f64>) -> String {
    match size {
        Some(bytes) => tr_with(
            "Removes {what} ({size}).",
            &[
                ("what", &removes),
                ("size", &crate::state::downloads::size_label(bytes, true)),
            ],
        ),
        None => tr_with("Removes {what}.", &[("what", &removes)]),
    }
}

#[derive(Debug, PartialEq)]
pub enum Download<'a> {
    None,
    Start,
    Confirm(&'a str),
}

pub fn download_rule<'a>(viewer: Option<&str>, host: &'a str, downloadable: bool) -> Download<'a> {
    if !downloadable {
        Download::None
    } else if viewer == Some(host) {
        Download::Start
    } else {
        Download::Confirm(host)
    }
}

#[test]
fn shared_download_rule_table() {
    use serde_json::{Value, json};
    let table: Value =
        serde_json::from_str(include_str!("../../../../core/download-rule.json")).unwrap();
    assert_eq!(table["version"], 2);
    let cases = table["cases"].as_array().unwrap();
    assert!(cases.len() >= 8);
    for case in cases {
        let row = &case["selected"];
        let actual = match download_rule(
            case["viewer"].as_str(),
            row["host"].as_str().unwrap(),
            row["downloadable"].as_bool().unwrap(),
        ) {
            Download::None => json!({"result":"none"}),
            Download::Start => json!({"result":"start"}),
            Download::Confirm(host) => json!({"result":"confirm","host":host}),
        };
        assert_eq!(actual, case["expect"], "{}", case["name"]);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn every() -> Vec<Dialog> {
        vec![
            Dialog::Shortcuts,
            Dialog::ExitMygs,
            Dialog::UnsavedExit { exit_mygs: false },
            Dialog::Uninstall {
                game: "local:steam:10".into(),
                title: "Portal".into(),
                size: Some(1024.0 * 1024.0 * 1024.0 * 3.5),
            },
            Dialog::RemoveLocal {
                game: "local:local:7".into(),
                id: "local:7".into(),
                name: "Doom".into(),
            },
            Dialog::SavesKept {
                path: "/home/u/.local/share/mygs/kept-saves/x".into(),
            },
        ]
    }

    #[test]
    fn names_match_the_web_modals_and_a_destructive_choice_never_takes_first_focus() {
        let names: Vec<_> = every().iter().map(Dialog::name).collect();
        assert_eq!(
            names,
            [
                "shortcuts",
                "exit-mygs",
                "unsaved-exit",
                "uninstall-game",
                "remove-local-game",
                "saves-kept"
            ]
        );
        for dialog in every() {
            let view = dialog.view("generic", false);
            let first = dialog.initial("generic");
            let menu = view.menu.iter().map(|row| (row.key.as_str(), row.danger));
            let choices = view.choices.iter().map(|c| (c.key, c.danger));
            let all: Vec<_> = menu.chain(choices).collect();
            let chosen = all.iter().find(|(key, _)| *key == first);
            let danger = chosen.expect("the initial choice is drawn").1;
            assert!(!danger, "{} opens on {first}", dialog.name());
            // Every drawn choice answers something.
            for (key, _) in all {
                assert!(dialog.answer(key).is_some(), "{} {key}", dialog.name());
            }
        }
    }

    #[test]
    fn the_exit_questions_keep_exit_mygs() {
        let unsaved = Dialog::UnsavedExit { exit_mygs: false };
        assert_eq!(unsaved.answer("stay"), Some(Answer::Close));
        assert_eq!(
            unsaved.answer("discard"),
            Some(Answer::Exit {
                exit_mygs: false,
                flush: false
            })
        );
        assert_eq!(
            Dialog::ExitMygs.answer("confirm"),
            Some(Answer::Exit {
                exit_mygs: true,
                flush: true
            })
        );
        assert_eq!(Dialog::ExitMygs.answer("stay"), None);
    }

    #[test]
    fn the_app_menu_opens_downloads_and_asks_before_exit_mygs() {
        let menu = Dialog::Shortcuts;
        assert_eq!(menu.initial("generic"), "downloads");
        assert_eq!(
            menu.answer("downloads"),
            Some(Answer::Open(Section::Downloads))
        );
        assert_eq!(
            menu.answer("exit-mygs"),
            Some(Answer::Ask(Dialog::ExitMygs))
        );
        let list = menu.view("playstation", false).shortcuts;
        let has = |list: &[Shortcut], what, keys| list.iter().any(|l| (l.0, &*l.1) == (what, keys));
        assert!(has(&list, "OK", "Enter / Cross"));
        assert!(has(&list, "Shortcuts & app actions", "? / Options"));
        let list = menu.view("xbox", false).shortcuts;
        assert!(has(&list, "Back", "Esc / B"));
    }

    #[test]
    fn the_answers_stand_safe_dangerous_action_and_only_a_harmless_one_opens_filled() {
        let see = |danger: bool, action: bool| {
            answers(
                choice("cancel", "Cancel"),
                danger.then(|| choice("discard", "Discard")),
                action.then(|| choice("save", "Save")),
            )
            .iter()
            .map(|c| (c.key, c.danger, c.initial))
            .collect::<Vec<_>>()
        };
        let safe = |filled| ("cancel", false, filled);
        let discard = ("discard", true, false);
        let save = ("save", false, true);
        assert_eq!(see(true, false), [safe(true), discard]);
        assert_eq!(see(false, true), [safe(false), save]);
        assert_eq!(see(true, true), [safe(false), discard, save]);
        assert_eq!(see(false, false), [safe(true)]);
    }

    #[test]
    fn uninstall_and_remove_say_what_goes_and_answer_with_the_game() {
        let all = every();
        let uninstall = &all[3];
        let view = uninstall.view("generic", false);
        assert_eq!(view.title, "Uninstall Portal?");
        assert_eq!(
            view.lines[0],
            "Setup changes are lost. Mods and other files you added stay."
        );
        assert_eq!(view.choices[0].label, "Cancel");
        assert_eq!(uninstall.initial("generic"), "cancel");
        assert_eq!(view.lines[1], "Removes Portal (3.5 GB).");
        assert_eq!(
            uninstall.view("generic", true).choices[1].label,
            "Uninstalling…"
        );
        assert_eq!(
            uninstall.answer("confirm"),
            Some(Answer::Uninstall("local:steam:10".into()))
        );
        assert_eq!(uninstall.answer("cancel"), Some(Answer::Close));
        let remove = &all[4];
        assert_eq!(
            remove.view("generic", false).lines[0],
            "Remove Doom from the library? The game files stay on disk."
        );
        assert_eq!(
            remove.answer("confirm"),
            Some(Answer::RemoveLocal {
                game: "local:local:7".into(),
                id: "local:7".into()
            })
        );
        assert_eq!(removal_line("Portal", None), "Removes Portal.");
    }
}
