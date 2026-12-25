//! The sources in Settings › Extensions (`state/settings_pages/ext_sources.rs`): a source's row with its two
//! controls, the add dialog with its confirm step, and the list of installed extensions a
//! removal asks about. Also the Store's ways into Settings: an extension's page and the
//! install confirmation.
use super::dialogs::{self, CANCEL, FIRST, OK, REMOVE_EXT};
use super::*;
use crate::state::dialogs::{answers, choice};
use crate::state::downloads::Job;
use crate::state::ext_store::{code_key, refusal, text as string};
use crate::state::settings_pages::Line;
use crate::state::settings_pages::ext_sources::{
    self as state, END, REFRESH, Sources, Step, trust,
};
use crate::ui::dialog::Hold;
use crate::views::window::{Part, Sheet, Value as Shown};
use iced::widget::column;

const STORE: &str = "settings:page:ext:store";
const GAME: &str = "settings:page:ext:game";
const ADD: &str = "settings:page:xsrc:add";
const PICK: &str = "settings:dialog:pick:";

fn sources(app: &App) -> &Sources {
    &app.settings_page.pages.ext_sources
}

/// A source row's controls by focus key: `true` for the second one, beside Refresh.
pub(super) fn row_key(key: &str) -> Option<bool> {
    let line = key.strip_prefix(pages::PAGE)?;
    line.starts_with(END)
        .then_some(true)
        .or_else(|| line.starts_with(REFRESH).then_some(false))
}

/// Left and Right move between a row's controls, Up and Down keep the column.
pub(super) fn step(app: &App, direction: Direction) -> Option<String> {
    let line = app.focus.focused.as_deref()?.strip_prefix(pages::PAGE)?;
    let ids: Vec<&str> = sources(app)
        .list
        .iter()
        .flatten()
        .filter_map(|s| s["id"].as_str())
        .collect();
    if format!("{}{line}", pages::PAGE) == ADD && direction == Direction::Up {
        return Some(pages::key(&format!("{REFRESH}{}", ids.last()?)));
    }
    let (column, id) = [REFRESH, END]
        .into_iter()
        .find_map(|c| Some((c, line.strip_prefix(c)?)))?;
    let at = ids.iter().position(|i| *i == id)?;
    let (column, at) = match direction {
        Direction::Right if column == REFRESH => (END, at),
        Direction::Left if column == END => (REFRESH, at),
        Direction::Down if at + 1 == ids.len() => return Some(ADD.into()),
        Direction::Down => (column, at + 1),
        Direction::Up if at > 0 => (column, at - 1),
        _ => return None,
    };
    Some(pages::key(&format!("{column}{}", ids[at])))
}

pub(super) fn row<'a>(app: &'a App, line: &Line, p: Palette) -> Option<Element<'a, Message>> {
    let id = line.key.strip_prefix(REFRESH)?;
    let source = sources(app).find(id)?;
    let end = app
        .settings_page
        .pages
        .find("Extensions", &format!("{END}{id}"))?;
    let lang = app.language;
    let who = [i18n::t(lang, &line.value), string(&source["publisher"])];
    let failed = app.settings_page.pages.errors.contains_key(&line.key)
        || (line.help.starts_with("extstore.error.") && source["broken"].is_string());
    let mut words = column![
        ui::row::clipped(line.label.clone(), tokens::TYPE_14, tokens::face(650), p.fg),
        ui::row::clipped(who.join(" · "), tokens::TYPE_12, tokens::FONT, p.muted),
    ]
    .spacing(tokens::SEGMENT_GAP)
    .width(Length::Fill);
    if !line.help.is_empty() {
        let ink = if failed { p.danger } else { p.muted };
        let help = i18n::t(lang, &line.help);
        words = words.push(ui::row::clipped(help, tokens::TYPE_12, tokens::FONT, ink));
    }
    let button = |line: &str, label: &str, enabled: bool| {
        let key = pages::key(line);
        hot(
            ui::button::sized(
                i18n::t(lang, label),
                None,
                ui::button::Look::Secondary,
                lit(app, &key),
                p,
                enabled.then(|| press(&key)),
                Some(tokens::JOB_BUTTON_WIDTH),
            ),
            &key,
        )
    };
    let content = row![
        words,
        button(&line.key, "sources.refresh", true),
        button(&end.key, &end.label, end.enabled)
    ]
    .spacing(tokens::SPACE_2)
    .align_y(iced::Alignment::Center);
    Some(
        container(content)
            .padding([0., tokens::SPACE_4])
            .center_y(tokens::SOURCE_ROW_HEIGHT)
            .style(move |_| ui::row::plain(ui::row::Ground::Rest, p))
            .into(),
    )
}

/// The Store row and Add source.
pub(super) fn start(app: &mut App, key: &str) -> Option<Task<Message>> {
    match key {
        STORE => Some(crate::views::store::open(app)),
        GAME => {
            let id = app.settings_page.pages.detail.as_ref()?.id.clone();
            Some(crate::views::next::follow(app, &id))
        }
        ADD => {
            dialogs::open(app, key, FIRST);
            Some(operation::focus(FIRST))
        }
        _ => None,
    }
}

/// The removal whose list the open dialog shows.
fn listed<'a>(app: &'a App, id: &str) -> Option<&'a state::Removal> {
    (row_key(id) == Some(true))
        .then_some(sources(app).removal.as_ref())
        .flatten()
}

pub(super) fn activate(app: &mut App, id: &str, key: &str) -> Option<Task<Message>> {
    if listed(app, id).is_some() {
        if let Some(at) = key.strip_prefix(PICK) {
            let sources = &mut app.settings_page.pages.ext_sources;
            let pick = &sources
                .removal
                .as_ref()?
                .installed
                .get(at.parse::<usize>().ok()?)?["id"];
            let pick = string(pick);
            sources.toggle_pick(&pick);
        } else if key == OK {
            let step = app.settings_page.pages.ext_sources.remove_picks();
            return Some(advance(app, step));
        } else if key == CANCEL {
            dialogs::close(app);
        }
        return Some(Task::none());
    }
    if id != ADD {
        return None;
    }
    if key == CANCEL {
        dialogs::close(app);
        return Some(Task::none());
    }
    if key != OK {
        return None;
    }
    app.settings_page.connect_error = None;
    if sources(app).added.is_none() {
        let fields = &app.settings_page.pages.secrets.0;
        let url = fields.get(FIRST).map_or("", String::as_str).trim();
        let payload = json!({"url": url});
        return Some(dialogs::request(app, "extensions.sources.add", payload));
    }
    if let Some(source) = sources(app).pending() {
        let payload = json!({"source": source});
        return Some(dialogs::request(app, "extensions.sources.accept", payload));
    }
    dialogs::close(app);
    Some(changed(app))
}

/// There is another source: its list is read again, and the Store's when it is open.
fn changed(app: &mut App) -> Task<Message> {
    let store = crate::views::store::reread(app);
    Task::batch([run(vec![state::list()]), store])
}

/// Closes the open dialog without ending the removal, then goes to its next step.
fn advance(app: &mut App, step: Option<Step>) -> Task<Message> {
    let removal = app.settings_page.pages.ext_sources.removal.take();
    dialogs::close(app);
    if let Some(removal) = &removal {
        let row = pages::key(&format!("{END}{}", removal.source));
        app.focus.focus(row);
    }
    app.settings_page.pages.ext_sources.removal = removal;
    match step {
        Some(Step::Extension(id)) => {
            // It opens by itself, so its action does not take the focus.
            dialogs::open(app, &format!("{REMOVE_EXT}{id}"), CANCEL);
            Task::none()
        }
        Some(Step::Send(request)) => run(vec![request]),
        None => Task::none(),
    }
}

pub(super) fn reply(
    app: &mut App,
    epoch: u64,
    op: &str,
    result: &Result<Value, Value>,
) -> Option<Task<Message>> {
    let open = epoch == app.settings_page.dialog_epoch;
    if op == "extensions.remove" {
        // One of the removal's picks went; a refusal stays on its own dialog.
        if !open || refusal(result).is_some() {
            return None;
        }
        let id = app
            .route
            .focus_before
            .as_deref()?
            .strip_prefix(REMOVE_EXT)?
            .to_owned();
        let step = app.settings_page.pages.ext_sources.extension_removed(&id)?;
        app.settings_page.dialog_busy = false;
        return Some(advance(app, Some(step)));
    }
    if !op.starts_with("extensions.sources.") {
        return None;
    }
    if !open {
        // Closed while the host was reading the source: nobody saw its warning.
        let mut late = Sources::default();
        if op == "extensions.sources.add" {
            let _ = late.add(result);
        }
        // `sync` sends it.
        let next = late.cancel_added().unwrap_or_else(state::list);
        app.settings_page.pending_order.push(next);
        return Some(Task::none());
    }
    app.settings_page.dialog_busy = false;
    let refused = if op == "extensions.sources.add" {
        app.settings_page.pages.ext_sources.add(result).err()
    } else {
        refusal(result)
    };
    if let Some(code) = refused {
        let words = i18n::t(app.language, &code_key(&code));
        app.settings_page.connect_error = Some(words);
        dialogs::failed(app);
        return Some(Task::none());
    }
    if op == "extensions.sources.accept" {
        app.settings_page.pages.ext_sources.added = None;
        dialogs::close(app);
        return Some(changed(app));
    }
    // A source nobody certified opens on the safe choice.
    app.typing = None;
    let risky = sources(app).pending().is_some();
    app.settings_page.offered = risky.then(|| recomp_changes::now(app));
    dialogs::focus_first(app, if risky { CANCEL } else { OK });
    Some(Task::none())
}

/// A settings dialog closed: what it was asking about ends with it.
pub(super) fn closed(app: &mut App) {
    if app.store.open {
        // The install confirmation belongs to the Store's Install.
        app.store.state.entry = None;
        app.focus.focus(crate::views::store::opener());
    }
    let sources = &mut app.settings_page.pages.ext_sources;
    let cancel = sources.cancel_added();
    if sources.removal.as_ref().is_some_and(|r| r.asked)
        && let Some(removal) = sources.removal.take()
    {
        app.focus
            .focus(pages::key(&format!("{END}{}", removal.source)));
    }
    // `sync` sends what waits here.
    app.settings_page.pending_order.extend(cancel);
}

/// The host's list of installed extensions opens as a question; focus leaves a row that went.
pub(super) fn sync(app: &mut App) {
    // Another window took its window's place, and nothing is asked of the host: it is over.
    if app.route.modal != dialogs::MODAL
        && sources(app)
            .removal
            .as_ref()
            .is_some_and(|r| r.asked && !r.sent)
    {
        app.settings_page.pages.ext_sources.removal = None;
    }
    // Its list is gone: a window without content would hold the pad.
    if app.route.modal == dialogs::MODAL
        && app.route.focus_before.as_deref().and_then(row_key) == Some(true)
        && sources(app).removal.is_none()
    {
        dialogs::close(app);
    }
    if !app.route.modal.is_empty() {
        return;
    }
    let here = on_page(app) && app.settings_page.category == Some("Extensions");
    let pages = &mut app.settings_page.pages;
    if let Some(removal) = &mut pages.ext_sources.removal
        && !removal.installed.is_empty()
        && !removal.asked
    {
        if here {
            removal.asked = true;
            let key = pages::key(&format!("{END}{}", removal.source));
            // It opens by itself after the host's reply, so its action does not take the focus.
            dialogs::open(app, &key, CANCEL);
        } else {
            pages.ext_sources.removal = None;
        }
        return;
    }
    if here
        && pages.ext_sources.list.is_some()
        && let Some(line) = app
            .focus
            .focused
            .as_deref()
            .and_then(|k| k.strip_prefix(pages::PAGE))
        && line.starts_with("xsrc:")
        && pages.find("Extensions", line).is_none()
    {
        app.focus.focus(ADD);
    }
}

pub(super) fn sheet(app: &App, id: &str) -> Option<Sheet> {
    let t = |key: &str| i18n::t(app.language, key);
    let page = &app.settings_page;
    if let Some(removal) = listed(app, id) {
        let source = sources(app).find(&removal.source);
        let name = source.map(|s| string(&s["name"])).unwrap_or_default();
        let picks = removal.installed.iter().enumerate().map(|(i, e)| {
            let on = removal.picks.iter().any(|p| e["id"] == *p);
            let key = format!("{PICK}{i}");
            Part::row(key, string(&e["name"]), Shown::Switch(on))
        });
        return Some(Sheet {
            title: i18n::t_with(app.language, "common.removeNamedQ", &[("name", &name)]),
            body: [Part::Line(t("sources.alsoRemove"))]
                .into_iter()
                .chain(picks)
                .collect(),
            answers: dialogs::asked(app, id, &t("common.cancel"), &t("common.remove")),
            ..Default::default()
        });
    }
    if id != ADD {
        return None;
    }
    let error = page.connect_error.clone();
    let Some(added) = &sources(app).added else {
        let submit = t(if page.dialog_busy {
            "extstore.checking"
        } else {
            "common.check"
        });
        let field = dialogs::typed(app, t("sources.url"));
        let entered = matches!(&field, Part::Field { value, .. } if !value.0.is_empty());
        return Some(Sheet {
            title: t("sources.add"),
            body: vec![field],
            error,
            answers: dialogs::asked(app, id, &t("common.cancel"), &submit),
            close: Some(CANCEL),
            asks: entered,
            hold: if entered { Hold::Loses } else { Hold::Free },
            ..Default::default()
        });
    };
    let source = &added["source"];
    let facts = [
        ("sources.publisher", string(&source["publisher"])),
        ("sources.fingerprint", string(&source["fingerprint"])),
        ("sources.certification", t(trust(source))),
    ];
    let facts = facts.map(|(label, value)| Part::Line(format!("{}: {value}", t(label))));
    // The host's own words, as it sent them.
    let warning = added["warning"].as_str();
    let warning = warning.map(|words| Part::Warning(words.into()));
    // Accept lets someone else's code run: it opened on Cancel. A certified one is added already.
    let answers = if sources(app).pending().is_some() {
        dialogs::asked(app, id, &t("common.cancel"), &t("sources.accept"))
    } else {
        answers(choice(OK, &t("sources.done")), None, None)
    };
    Some(Sheet {
        title: string(&source["name"]),
        body: facts.into_iter().chain(warning).collect(),
        error,
        answers,
        ..Default::default()
    })
}

/// An installed Store item opens its page on Extensions.
pub(crate) fn open_extension(app: &mut App, id: &str) -> Task<Message> {
    let page = choose(app, "Extensions");
    let requests = app
        .settings_page
        .pages
        .extension_action(&format!("extension:{id}"), 0)
        .unwrap_or_default();
    focus_first(app);
    Task::batch([page, run(requests), focus_moved(app)])
}

/// The extension's page on its Remove, which asks first.
pub(crate) fn open_removal(app: &mut App, id: &str) -> Task<Message> {
    enter(app);
    let page = open_extension(app, id);
    app.focus.focus(format!("{REMOVE_EXT}{id}"));
    Task::batch([page, focus_moved(app)])
}

/// The existing install confirmation for the Store's inspected entry: exactly the release that
/// was inspected, so no channel or version choice. `changed` when it replaces one the owner confirmed.
/// `false` when there is nothing to confirm.
pub(crate) fn confirm_install(app: &mut App, reply: &Value, changed: bool) -> bool {
    dialogs::open(app, versions::ADD, CANCEL);
    let mut summary = reply["summary"].clone();
    if reply["url"].is_string() {
        summary["url"] = reply["url"].clone();
    }
    versions::inspected(app, &json!({"summary": summary}));
    if app.settings_page.inspected.is_none() {
        dialogs::close(app);
        return false;
    }
    if changed {
        versions::changed(app);
    }
    true
}

/// The installs of the open extension that ended, by their row.
pub(crate) fn ended(app: &App) -> Vec<String> {
    let Some(d) = &app.settings_page.pages.detail else {
        return Vec::new();
    };
    let jobs = app.downloads.local.jobs.iter();
    jobs.filter(|j| j.finished() && j.payload["extension"]["id"] == d.id)
        .map(Job::key)
        .collect()
}

/// Reads the open extension again when one of its installs ended since `before`: it has another
/// version now, or the offer that was refused is no longer the one to send.
pub(crate) fn reread(app: &App, before: &[String]) -> Task<Message> {
    if ended(app).iter().all(|job| before.contains(job)) {
        return Task::none();
    }
    run(vec![crate::state::settings_pages::extensions::list()])
}

/// An installed extension's page with a new check for updates; installs nothing.
pub(crate) fn check_extension(app: &mut App, id: &str) -> Task<Message> {
    enter(app);
    let page = open_extension(app, id);
    let pages = &mut app.settings_page.pages;
    let check = pages.extension_action("ext:refresh", 0);
    Task::batch([page, run(check.unwrap_or_default())])
}

/// Review on an install whose release changed: an installed extension's page with a new
/// check, or the confirmation again. Neither installs anything.
pub(crate) fn check_release(app: &mut App, job: &Job) -> Task<Message> {
    if let Some(id) = job.payload["extension"]["id"].as_str() {
        return check_extension(app, id);
    }
    enter(app);
    let name = crate::state::downloads::extension_job(job).map_or_else(String::new, |(n, _)| n);
    let page = choose(app, "Extensions");
    let url = string(&job.payload["url"]);
    let check = versions::check_again(app, &name, &url, &job.payload["extension"]);
    Task::batch([page, check])
}

pub(crate) fn close_dialog(app: &mut App) {
    dialogs::close(app);
}

#[cfg(test)]
#[path = "ext_sources_tests.rs"]
mod tests;
