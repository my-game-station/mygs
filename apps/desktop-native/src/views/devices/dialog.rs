//! The Devices dialogs: a card's menu (drawn by `views::menu`), Rename (this device, the
//! group), the Leave and Remove questions, Add device (Nearby), Close game and the stopped
//! start, and the join dialogs of `join.rs`.
use super::*;
use crate::i18n::{t, t_with, tr};
use crate::state::dialogs::{answers, choice};
use crate::state::menu::{Item as Entry, Menu};
use crate::ui::dialog::Hold;
use crate::views::window::{Part, Sheet};

pub(super) const CANCEL: &str = "devices:cancel";
pub(super) const SAVE: &str = "devices:save";
pub(super) const FIELD: &str = "devices:field";
const MENU_ITEM: &str = "devices:menu:";

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Kind {
    RenameDevice,
    RenameGroup,
    Leave,
    Remove {
        id: String,
        name: String,
    },
    Recover,
    /// Add device: Nearby's alone devices.
    Nearby,
    /// This device's ask or invite (`join.rs`).
    Asking,
    /// An incoming request (`join.rs`).
    Request(String),
}

#[derive(Debug)]
pub(super) struct Dialog {
    pub(super) kind: Kind,
    /// The text field's value.
    pub(super) draft: String,
    /// A request between two alone devices: the group name comes first.
    pub(super) naming: bool,
    pub(super) busy: bool,
    /// The number circle sent, drawn filled while the answer comes.
    pub(super) picked: Option<String>,
    pub(super) error: String,
}

/// A name the group accepts: 1 to 40 characters once trimmed.
fn valid_name(name: &str) -> bool {
    (1..=40).contains(&name.trim().chars().count())
}

impl Dialog {
    pub(super) fn new(kind: Kind) -> Dialog {
        Dialog {
            kind,
            draft: String::new(),
            naming: false,
            busy: false,
            picked: None,
            error: String::new(),
        }
    }
    pub(super) fn rename_device(app: &App) -> Dialog {
        Dialog {
            draft: list(app)[0].name.clone(),
            ..Dialog::new(Kind::RenameDevice)
        }
    }
    pub(super) fn rename_group(app: &App) -> Dialog {
        Dialog {
            draft: app.devices.group.group_name().to_owned(),
            ..Dialog::new(Kind::RenameGroup)
        }
    }
    pub(super) fn leave() -> Dialog {
        Dialog::new(Kind::Leave)
    }
    pub(super) fn remove(device: &Device) -> Dialog {
        Dialog::new(Kind::Remove {
            id: device.id.clone(),
            name: device.name.clone(),
        })
    }
    pub(super) fn recover() -> Dialog {
        Dialog::new(Kind::Recover)
    }
    pub(super) fn nearby() -> Dialog {
        Dialog::new(Kind::Nearby)
    }
    /// The route's dialog name.
    fn name(&self) -> &'static str {
        match self.kind {
            Kind::RenameDevice => "rename-device",
            Kind::RenameGroup => "rename-group",
            Kind::Leave => "leave-group",
            Kind::Remove { .. } => "remove-device",
            Kind::Recover => "recover-start",
            Kind::Nearby => "add-device",
            Kind::Asking => "join-asking",
            Kind::Request(_) => "join-request",
        }
    }

    /// The key focus starts on: the main action, or Cancel where that action loses something.
    fn first_focus(&self, app: &App) -> String {
        let nearest = || {
            let rows = app.devices.group.nearby_rows();
            rows.into_iter().next().map(near).map(|(key, _)| key)
        };
        match self.kind {
            Kind::RenameDevice | Kind::RenameGroup => FIELD.into(),
            Kind::Nearby => nearest().unwrap_or_else(|| CANCEL.into()),
            Kind::Recover => SAVE.into(),
            Kind::Leave | Kind::Remove { .. } => CANCEL.into(),
            Kind::Asking | Kind::Request(_) => join::first_focus(app, self),
        }
    }

    fn title(&self, app: &App) -> String {
        let language = app.language;
        let group = app.devices.group.group_name();
        match &self.kind {
            Kind::RenameDevice => t(language, "join.renameDevice"),
            Kind::RenameGroup => t(language, "join.renameGroup"),
            Kind::Leave => t_with(language, "join.leaveAsk", &[("group", group)]),
            Kind::Remove { name, .. } => t_with(
                language,
                "join.removeAsk",
                &[("device", name), ("group", group)],
            ),
            Kind::Recover => tr("Clear stopped game start?").into(),
            Kind::Nearby => t(language, "join.addDevice"),
            Kind::Asking | Kind::Request(_) => join::title(app, self),
        }
    }

    /// What went wrong, or why the name can't be saved.
    fn problem(&self, language: Language) -> String {
        let named = matches!(self.kind, Kind::RenameDevice | Kind::RenameGroup) || self.naming;
        if self.error.is_empty() && named && !valid_name(&self.draft) {
            return t(language, "join.refused.invalidName");
        }
        self.error.clone()
    }

    pub(super) fn enabled(&self, key: &str) -> bool {
        if key == CANCEL {
            return true;
        }
        if self.busy {
            return false;
        }
        match self.kind {
            Kind::RenameDevice | Kind::RenameGroup if key == SAVE => valid_name(&self.draft),
            Kind::Request(_) if self.naming => valid_name(&self.draft),
            _ => true,
        }
    }

    pub(super) fn sheet(&self, app: &App) -> Sheet {
        let t = |key: &str| t(app.language, key);
        let cancel = || choice(CANCEL, &t("join.cancel"));
        let save = |label: &str| {
            let mut save = choice(SAVE, label);
            save.locked = !self.busy && !self.enabled(SAVE);
            save.waits = self.busy;
            save
        };
        let group = &app.devices.group;
        let problem = self.problem(app.language);
        let own = Sheet {
            title: self.title(app),
            error: (!problem.is_empty()).then_some(problem),
            hold: if self.busy { Hold::Loses } else { Hold::Free },
            ..Default::default()
        };
        match &self.kind {
            Kind::RenameDevice | Kind::RenameGroup => {
                let device = self.kind == Kind::RenameDevice;
                let (label, was) = if device {
                    ("join.deviceName", list(app)[0].name.clone())
                } else {
                    ("join.groupName", group.group_name().to_owned())
                };
                Sheet {
                    body: vec![Part::field(FIELD, t(label), &self.draft)],
                    answers: answers(cancel(), None, Some(save(&t("join.save")))),
                    hold: if self.busy || self.draft != was {
                        Hold::Loses
                    } else {
                        Hold::Free
                    },
                    ..own
                }
            }
            Kind::Leave => Sheet {
                answers: answers(cancel(), Some(save(&t("join.leave"))), None),
                ..own
            },
            Kind::Remove { .. } => Sheet {
                answers: answers(cancel(), Some(save(&t("join.remove"))), None),
                ..own
            },
            Kind::Recover => {
                let words = tr(
                    "MyGS checks that the stopped start has ended. Saved progress stays in place.",
                );
                let clear = save(tr("Clear stopped start"));
                Sheet {
                    body: vec![Part::Status(words.into())],
                    answers: answers(cancel(), None, Some(clear)),
                    ..own
                }
            }
            Kind::Nearby => {
                let rows = group.nearby_rows();
                let mut body = vec![];
                if app.devices.searching {
                    body.push(Part::Waiting(t("join.searching")));
                } else if rows.is_empty() {
                    body.push(Part::Status(t("join.noDevices")));
                }
                body.extend(rows.into_iter().map(near).map(|(key, label)| {
                    Part::Action(Entry {
                        key,
                        label,
                        icon: None,
                        danger: false,
                        // One press asks that device at once.
                        opens: false,
                    })
                }));
                let close = choice(CANCEL, &t("join.close"));
                Sheet {
                    body,
                    answers: answers(close, None, None),
                    ..own
                }
            }
            Kind::Asking | Kind::Request(_) => join::sheet(app, self, own),
        }
    }
}

/// A device nearby, by its focus key and name.
fn near(row: &group_state::NearbyRow) -> (String, String) {
    match row {
        group_state::NearbyRow::Device { id, name, .. }
        | group_state::NearbyRow::Group { id, name, .. } => (format!("{NEAR}{id}"), name.clone()),
    }
}

/// Open `dialog` over the page, focus on `first_focus`.
pub(super) fn open(app: &mut App, dialog: Dialog) -> Task<Message> {
    app.route
        .open_modal(dialog.name(), app.focus.focused.clone());
    let focus = dialog.first_focus(app);
    app.devices.dialog = Some(dialog);
    app.focus.focus(focus);
    Task::none()
}

/// Close the dialog; focus goes back where it was.
pub(super) fn close(app: &mut App) {
    if app.devices.dialog.take().is_none() {
        return;
    }
    app.route.modal.clear();
    if let Some(key) = app.route.focus_before.take() {
        app.focus.focus(key);
    }
}

/// A refusal shown in the open dialog, with focus where it opened; false when no dialog shows
/// it.
pub(super) fn refused(app: &mut App, words: &str) -> bool {
    let Some(d) = app.devices.dialog.as_mut() else {
        return false;
    };
    d.busy = false;
    d.picked = None;
    d.error = words.to_owned();
    if app.focus.focused.as_deref() == Some(SAVE) {
        let first = app.devices.dialog.as_ref().map(|d| d.first_focus(app));
        app.focus.focus(first.unwrap_or_default());
    }
    true
}

/// The router closed the dialog (another screen opened over it).
pub(super) fn sync(app: &mut App) {
    if app.route.modal != MENU {
        app.devices.menu = None;
    }
    if app.devices.dialog.is_some() && app.route.modal.is_empty() {
        app.devices.dialog = None;
    }
}

pub(super) fn input(app: &mut App, value: String) {
    if let Some(d) = &mut app.devices.dialog {
        d.draft = value.chars().take(40).collect();
    }
}

pub(super) fn menu(app: &mut App, key: &str) -> Task<Message> {
    let all = list(app);
    let Some(device) = all
        .iter()
        .find(|d| card_key(d) == key)
        .cloned()
        .or_else(|| opened(app, &all))
    else {
        return Task::none();
    };
    if app.route.device_detail.is_none() {
        app.focus.focus(card_key(&device));
    }
    app.route.open_modal(MENU, app.focus.focused.clone());
    app.focus.focus(format!("{MENU_ITEM}0"));
    app.devices.menu = Some(Offers::Device(Box::new(device)));
    Task::none()
}

/// What an open menu is about: a device, or this device and its group.
#[derive(Clone, Debug)]
pub(super) enum Offers {
    Device(Box<Device>),
    Group,
}

/// The names and leaving, behind the page's More.
pub(super) fn group_menu(app: &mut App) {
    app.route.open_modal(MENU, Some(MORE.into()));
    app.focus.focus(format!("{MENU_ITEM}0"));
    app.devices.menu = Some(Offers::Group);
}

/// The menu's lines: the control each stands for, its words and whether it takes away.
fn group_lines(app: &App) -> Vec<(&'static str, &'static str, bool)> {
    let mut lines = vec![(RENAME_DEVICE, "join.renameDevice", false)];
    if app.devices.group.group.is_some() {
        lines.push((RENAME_GROUP, "join.renameGroup", false));
        lines.push((LEAVE, "join.leaveGroup", true));
    }
    lines
}

/// What a device's card offers.
pub(super) fn action_menu(app: &App, menu: &Offers) -> Menu {
    let device = match menu {
        Offers::Device(device) => device,
        Offers::Group => {
            let lines = group_lines(app).into_iter().enumerate();
            return Menu {
                title: crate::i18n::t(app.language, "nav.devices"),
                items: lines
                    .map(|(i, (_, words, danger))| Entry {
                        key: format!("{MENU_ITEM}{i}"),
                        label: crate::i18n::t(app.language, words),
                        icon: None,
                        danger,
                        opens: true,
                    })
                    .collect(),
                ..Default::default()
            };
        }
    };
    let actions = devices::device_actions(device).into_iter().enumerate();
    Menu {
        title: device.name.clone(),
        items: actions
            .map(|(i, a)| Entry {
                key: format!("{MENU_ITEM}{i}"),
                label: a.label.into(),
                icon: None,
                danger: a.danger,
                opens: a.id != ActionId::Wake,
            })
            .collect(),
        ..Default::default()
    }
}

pub(super) fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    if let Some(i) = key.strip_prefix(MENU_ITEM) {
        let device = match app.devices.menu.take()? {
            Offers::Device(device) => device,
            Offers::Group => {
                let (key, ..) = *group_lines(app).get(i.parse::<usize>().ok()?)?;
                app.route.modal.clear();
                app.focus.focus(MORE);
                return super::confirm(app, key);
            }
        };
        let action = devices::device_actions(&device)
            .get(i.parse::<usize>().ok()?)?
            .id;
        app.route.modal.clear();
        if let Some(key) = app.route.focus_before.take() {
            app.focus.focus(key);
        }
        return Some(act(app, &device, action));
    }
    let d = app.devices.dialog.as_ref()?;
    if key.starts_with(NEAR) {
        return None;
    }
    if !d.enabled(key) {
        return Some(Task::none());
    }
    if let Some(task) = join::confirm(app, key) {
        return Some(task);
    }
    Some(match key {
        // Leaving a request is not an answer: it waits, and does not open again by itself.
        CANCEL => join::back(app).unwrap_or_else(|| {
            close(app);
            Task::none()
        }),
        FIELD => operation::focus(FIELD),
        SAVE => submit(app),
        _ => Task::none(),
    })
}

fn submit(app: &mut App) -> Task<Message> {
    let Some(d) = app.devices.dialog.as_mut() else {
        return Task::none();
    };
    let name = d.draft.trim().to_owned();
    let op = match &d.kind {
        Kind::RenameDevice => GroupOp::RenameDevice(name),
        Kind::RenameGroup => GroupOp::RenameGroup(name),
        Kind::Leave => GroupOp::Leave,
        Kind::Remove { id, .. } => GroupOp::Remove(id.clone()),
        Kind::Recover => {
            d.busy = true;
            let payload = json!({"confirmed": true});
            return call("host.preparation.recover", payload, Msg::Answered);
        }
        _ => return Task::none(),
    };
    d.busy = true;
    d.error.clear();
    run(op)
}

/// The pad in a dialog: B closes it (a request keeps waiting).
pub(super) fn navigate(app: &mut App, action: &str) -> Option<Task<Message>> {
    if app.devices.dialog.is_some() {
        if action == "back" {
            return Some(join::back(app).unwrap_or_else(|| {
                close(app);
                Task::none()
            }));
        }
        if matches!(
            action,
            "menu" | "app-menu" | "notifications" | "next-section" | "previous-section"
        ) {
            return Some(Task::none());
        }
    } else if action == "menu" && on_page(app) && app.route.modal.is_empty() {
        let key = app.focus.focused.clone().unwrap_or_default();
        return Some(menu(app, &key));
    }
    None
}

/// The name's box, for the on-screen keyboard.
pub(super) fn text_field(app: &App, key: &str) -> Option<crate::osk::Field> {
    let d = app.devices.dialog.as_ref().filter(|_| key == FIELD)?;
    // The numbers come after Continue with the first one focused: a second press would pick it.
    let next = if d.naming {
        Message::Devices(Msg::Named)
    } else {
        press(SAVE)
    };
    (!d.busy).then(|| crate::osk::Field {
        value: d.draft.clone(),
        secure: false,
        lines: false,
        input: Box::new(|text| Message::Devices(Msg::Input(text))),
        submit: Some(next),
    })
}
