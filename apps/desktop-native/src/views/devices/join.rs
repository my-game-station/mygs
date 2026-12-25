//! The join dialogs. Requester: the two digits to pick on the other device, the countdown and
//! Cancel. Approver (or an invite received): three choices and Reject, focus on the first
//! choice; B closes the dialog and the request keeps waiting. Between two alone devices the
//! approver names the new group first ("Home", focus on Continue).
use super::dialog::{CANCEL, Dialog, FIELD, Kind, close, open};
use super::*;
use crate::i18n::t;
use crate::state::dialogs::{Choice, answers, choice};
use crate::state::group::{DEFAULT_GROUP_NAME, Incoming, countdown as countdown_words};
use crate::ui::dialog::Hold;
use crate::views::window::{Part, Sheet};

pub(super) const PICK: &str = "join:pick:";
pub(super) const REJECT: &str = "join:reject";
pub(super) const CONTINUE: &str = "join:continue";

/// The dialogs follow the group: this device's ask shows its digits, a request here shows
/// its choices, and either closes once it ended.
pub(super) fn follow(app: &mut App) {
    let g = &app.devices.group;
    let ended = match app.devices.dialog.as_ref().map(|d| &d.kind) {
        Some(Kind::Asking) => g.outgoing.is_none(),
        Some(Kind::Request(id)) => g.incoming(id).is_none(),
        _ => false,
    };
    let live: Vec<String> = g.incoming.iter().map(|r| r.request.clone()).collect();
    if ended {
        close(app);
    }
    app.devices.dismissed.retain(|id| live.contains(id));
    if app.devices.dialog.is_some() || !app.route.modal.is_empty() {
        return;
    }
    let here = on_page(app);
    let g = &app.devices.group;
    // Open on its toast or card shows the numbers over any page.
    let wanted = app.devices.wanted.as_deref().and_then(|id| g.incoming(id));
    if wanted.is_none() && here && g.outgoing.is_some() {
        let _ = open(app, Dialog::new(Kind::Asking));
        return;
    }
    let waiting = |r: &&Incoming| here && !app.devices.dismissed.contains(&r.request);
    let Some(request) = wanted.or_else(|| g.incoming.iter().find(waiting)) else {
        return;
    };
    let naming = g.names_new_group(request);
    let dialog = Dialog {
        naming,
        draft: if naming {
            DEFAULT_GROUP_NAME.into()
        } else {
            String::new()
        },
        ..Dialog::new(Kind::Request(request.request.clone()))
    };
    let _ = open(app, dialog);
    app.devices.wanted = None;
}

/// The requester starts on Cancel (its only action); an approver on the first choice, or on
/// Continue while naming the group.
pub(super) fn first_focus(app: &App, d: &Dialog) -> String {
    match &d.kind {
        Kind::Request(_) if d.naming => CONTINUE.to_owned(),
        Kind::Request(id) if app.devices.group.incoming(id).is_some() => format!("{PICK}0"),
        _ => CANCEL.to_owned(),
    }
}

pub(super) fn title(app: &App, d: &Dialog) -> String {
    let language = app.language;
    let g = &app.devices.group;
    match &d.kind {
        Kind::Asking => g.outgoing_words(language),
        Kind::Request(id) => g
            .incoming(id)
            .map(|r| g.incoming_title(language, r))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// The requester's number and its countdown; the approver's name for the group, then the numbers
/// to pick from.
pub(super) fn sheet(app: &App, d: &Dialog, own: Sheet) -> Sheet {
    let t = |key: &str| t(app.language, key);
    let g = &app.devices.group;
    let own = Sheet {
        whose: format!("{:?}", d.kind),
        kind: ui::dialog::Kind::Centred,
        ..own
    };
    let only = |key, label: &str| answers(choice(key, &t(label)), None, None);
    let Kind::Request(id) = &d.kind else {
        let asked = g.outgoing.as_ref().filter(|o| o.refused.is_none());
        let label = if g.outgoing.as_ref().is_some_and(|o| o.refused.is_some()) {
            "join.close"
        } else {
            "join.cancel"
        };
        let body = asked.map(|o| match o.digits {
            None => vec![Part::Waiting(countdown_words(o.left))],
            Some(digits) => vec![Part::Number(digits), Part::Line(countdown_words(o.left))],
        });
        return Sheet {
            body: body.unwrap_or_default(),
            answers: only(CANCEL, label),
            hold: if asked.is_some() {
                Hold::Loses
            } else {
                Hold::Free
            },
            ..own
        };
    };
    if d.naming {
        let mut answers = only(CONTINUE, "join.continue");
        answers[0].locked = !d.enabled(CONTINUE);
        let typed = d.draft != DEFAULT_GROUP_NAME;
        return Sheet {
            body: vec![Part::field(FIELD, t("join.groupName"), &d.draft)],
            answers,
            close: Some(CANCEL),
            decides: true,
            asks: typed,
            hold: if typed { Hold::Loses } else { Hold::Free },
            ..own
        };
    }
    let Some(request) = g.incoming(id) else {
        return Sheet {
            answers: only(CANCEL, "join.close"),
            ..own
        };
    };
    let numbers = request.choices.iter().enumerate();
    let numbers = numbers.map(|(i, number)| (format!("{PICK}{i}"), *number));
    let reject = Choice {
        waits: d.busy,
        ..choice(REJECT, &t("join.reject"))
    };
    Sheet {
        body: vec![
            Part::Numbers(numbers.collect(), d.picked.clone()),
            Part::Line(countdown_words(request.left)),
        ],
        answers: vec![reject],
        decides: true,
        ..own
    }
}

pub(super) fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    let d = app.devices.dialog.as_mut()?;
    match (&d.kind, key) {
        (Kind::Asking, CANCEL) => {
            let request = app
                .devices
                .group
                .outgoing
                .as_ref()
                .map(|o| o.request.clone())
                .unwrap_or_default();
            app.devices.group.outgoing = None;
            close(app);
            Some(run(GroupOp::Cancel(request)))
        }
        (Kind::Request(_), CONTINUE) => {
            d.naming = false;
            app.focus.focus(format!("{PICK}0"));
            Some(Task::none())
        }
        (Kind::Request(id), _) if key == REJECT || key.starts_with(PICK) => {
            let request = app.devices.group.incoming(id)?;
            let pick = match key.strip_prefix(PICK) {
                Some(i) => Some(*request.choices.get(i.parse::<usize>().ok()?)?),
                None => None,
            };
            let group_name = app
                .devices
                .group
                .names_new_group(request)
                .then(|| d.draft.trim().to_owned());
            let op = GroupOp::Decide {
                request: id.clone(),
                pick,
                group_name,
            };
            d.busy = true;
            d.picked = pick.is_some().then(|| key.to_owned());
            d.error.clear();
            Some(run(op))
        }
        _ => None,
    }
}

/// B on a request leaves it waiting (for another member, or its end); B on this device's
/// own ask cancels it.
pub(super) fn back(app: &mut App) -> Option<Task<Message>> {
    match &app.devices.dialog.as_ref()?.kind {
        Kind::Request(id) => {
            app.devices.dismissed.insert(id.clone());
            close(app);
            Some(Task::none())
        }
        Kind::Asking => confirm(app, CANCEL),
        _ => None,
    }
}
