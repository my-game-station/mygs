//! What a recomp's release has other than the owner confirmed (`state/recomp_changes.rs`): the
//! question for an install that runs in this window or came from the Store, and for a job that
//! waits in Downloads. A row says each kind of change and opens to its exact values.
use super::dialogs::{self, CANCEL, DISMISS, OK};
use super::*;
use crate::components::change_card::{CAPTION, change_card, ends, height, part_key};
use crate::state::dialogs::{Choice, answers, choice};
use crate::state::recomp_changes::{Ask, Changes, Question, plain, quoted};
use iced::widget::column;

/// A row's key ends with its place, a card's with its row's and its own. A card's parts add theirs.
const ROW: &str = "settings:dialog:change:";
const GAP: f32 = tokens::SPACE_2;
/// The lines a project's name may take.
const NAME_LINES: f32 = 2.;
const NAME_LINE: f32 = 1.3;

/// The question, only while its dialog is up: another dialog can take its place.
pub(crate) fn question(app: &App) -> Option<&Question> {
    let question = app.settings_page.recomp.as_ref();
    question.filter(|_| app.route.modal == dialogs::MODAL)
}

/// A question whose dialog went is over.
pub(super) fn sync(app: &mut App) {
    if question(app).is_none() {
        app.settings_page.recomp = None;
    }
}

/// When the message that runs now came.
pub(super) fn now(app: &App) -> std::time::Instant {
    app.motion_input.unwrap_or_else(std::time::Instant::now)
}

/// The install of a pasted address, kept to ask it again.
pub(super) fn install(app: &mut App, name: String, payload: Value) -> Task<Message> {
    app.settings_page.installing = Some((name, payload.clone()));
    dialogs::request(app, "extensions.install", payload)
}

/// A refused install that lists what differs asks about it. Without the list the question
/// before it is over, and the refusal is worded as any other.
pub(super) fn refused(app: &mut App, reply: &Result<Value, Value>) -> Option<Task<Message>> {
    app.settings_page.recomp = None;
    let (name, payload) = app.settings_page.installing.take()?;
    if app.route.modal != dialogs::MODAL {
        return None;
    }
    let changes = Changes::read(&reply.as_ref().ok()?["changes"])?;
    Some(ask(app, payload, &name, &changes))
}

/// Asks about the refused install `payload`.
pub(crate) fn ask(app: &mut App, payload: Value, name: &str, changes: &Changes) -> Task<Message> {
    let question = Question::new(Ask::Install(payload), name, changes, app.language);
    open(app, versions::ADD, question, "")
}

/// Asks about the job of a Downloads row; `key` is its button. Another action's end comes first.
pub(crate) fn review(app: &mut App, row: &str, key: &str) -> Task<Message> {
    if app.downloads.acting > 0 {
        return Task::none();
    }
    let Some((job, changes)) = app.downloads.changes(row) else {
        return Task::none();
    };
    let (name, version) = crate::state::downloads::extension_job(&job).unwrap_or_default();
    let question = Question::new(Ask::Job(row.into()), &name, &changes, app.language);
    open(app, key, question, &version)
}

fn open(app: &mut App, key: &str, mut question: Question, version: &str) -> Task<Message> {
    dialogs::open(app, key, CANCEL);
    if question.installed && !question.name.is_empty() {
        question.title = title(&question.name, version, app.language);
    }
    for card in question.rows.iter_mut().flat_map(|row| &mut row.cards) {
        card.ends = ends(card, ui::dialog::INSIDE);
    }
    // Nothing but what decides what runs, and room for all of it: it is open already.
    let runs = question.rows.iter().all(|row| row.warns);
    let fits = runs && fits(app, &question);
    question.rows.iter_mut().for_each(|row| row.open = fits);
    question.since = Some(now(app));
    app.settings_page.recomp = Some(question);
    // It can take the place of an older question that was read to its end.
    operation::scroll_to(ui::dialog::BODY, offset(0.))
}

/// "Install “Port” 2?", for what is compared with the installed version. The name and the version
/// are the project's words: nothing in them is hidden or closes the quotation marks, and they
/// are cut to two lines of title.
fn title(name: &str, version: &str, language: Language) -> String {
    let version = (!version.is_empty()).then(|| {
        let version = quoted(version);
        let (font, size) = (ui::display(&version), tokens::TYPE_28);
        ui::elide(&version, font, size, ui::dialog::INSIDE / 3.)
    });
    let key = if version.is_some() {
        "recomp.title.version"
    } else {
        "recomp.title.named"
    };
    let version = i18n::isolated(language, version.unwrap_or_default());
    let fill = |name: &str| {
        let name = i18n::isolated(language, name.to_owned());
        i18n::t_with(language, key, &[("name", &name), ("version", &version)])
    };
    fill(&ui::shorten(&quoted(name), |name| {
        ui::dialog::title_fits(&fill(name))
    }))
}

/// Whether all of it shows at once when every row is open.
fn fits(app: &App, question: &Question) -> bool {
    let rows = question.rows.iter();
    let high = rows.map(|row| {
        let parts = row
            .cards
            .iter()
            .map(|card| height(card, ui::dialog::INSIDE) + GAP);
        tokens::ROW_HEIGHT + GAP + parts.sum::<f32>()
    });
    let room = ui::dialog::room(
        &question.title,
        false,
        None,
        &choices(app, question),
        Default::default(),
        app.window_size,
    );
    // The name takes two lines at most, and one can say what is not listed.
    let above = tokens::TYPE_14 + (NAME_LINES * NAME_LINE + 1.5) * tokens::TYPE_14 + 2. * GAP;
    above + high.sum::<f32>() <= room
}

/// The job was answered elsewhere, ended, or waits with another file: its question closes.
pub(crate) fn close_answered(app: &mut App) {
    if let Some(Question {
        ask: Ask::Job(row),
        file,
        ..
    }) = question(app)
        && app
            .downloads
            .changes(row)
            .is_none_or(|(_, now)| now.file != *file)
    {
        dialogs::close(app);
    }
}

/// The focus keys of the rows and the open cards, from top to bottom.
pub(super) fn rows(question: &Question) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for (r, row) in question.rows.iter().enumerate() {
        let key = format!("{ROW}{r}");
        rows.push(vec![key.clone()]);
        for (c, card) in row.cards.iter().enumerate().filter(|_| row.open) {
            let card_key = format!("{key}:{c}");
            rows.extend((0..card.ends.len()).map(|part| vec![part_key(&card_key, part)]));
        }
    }
    rows
}

/// The answers. The yes lets another program run, so the safe one is filled and the yes plain.
pub(super) fn choices(app: &App, question: &Question) -> Vec<Choice> {
    let t = |key: &str| i18n::t(app.language, key);
    let no = match question.ask {
        Ask::Install(_) => "common.cancel",
        Ask::Job(_) => "recomp.cancelDownload",
    };
    let yes = if app.settings_page.dialog_busy {
        "recomp.working"
    } else {
        "extstore.install"
    };
    let mut choices = answers(choice(CANCEL, &t(no)), None, None);
    choices.push(choice(OK, &t(yes)));
    choices
}

/// Left and Right leave the list for the safe answer: it can be long.
pub(super) fn step(app: &mut App, direction: Direction) -> Option<Task<Message>> {
    question(app)?;
    let listed = app.focus.focused.as_ref()?.starts_with(ROW);
    if !listed || matches!(direction, Direction::Up | Direction::Down) {
        return None;
    }
    app.focus.focus(CANCEL);
    Some(Task::none())
}

pub(super) fn activate(app: &mut App, key: &str) -> Option<Task<Message>> {
    if question(app)?.unread(now(app)) {
        // A click has moved the focus to what it pressed.
        app.focus.focus(CANCEL);
        return Some(Task::none());
    }
    // A request that runs goes on whatever is pressed now; B still closes the window.
    if app.settings_page.dialog_busy && matches!(key, CANCEL | OK) {
        return Some(Task::none());
    }
    if let Some(row) = key.strip_prefix(ROW) {
        // A card opens nothing.
        let row = row.parse::<usize>().ok();
        let rows = &mut app.settings_page.recomp.as_mut()?.rows;
        if let Some(row) = row.and_then(|at| rows.get_mut(at)) {
            row.open = !row.open && !row.cards.is_empty();
        }
        return Some(Task::none());
    }
    let question = app.settings_page.recomp.as_ref()?;
    match key {
        DISMISS => {
            dialogs::close(app);
        }
        CANCEL | OK => {
            let yes = key == OK;
            if let Ask::Job(row) = &question.ask {
                let row = row.clone();
                let file = yes.then(|| question.file.clone());
                let sent = crate::views::downloads::answer(app, &row, file.as_deref());
                if sent.is_some() {
                    dialogs::close(app);
                }
                return Some(sent.unwrap_or_else(Task::none));
            }
            if !yes {
                dialogs::close(app);
                return Some(Task::none());
            }
            let payload = question.accepted()?;
            let name = question.name.clone();
            return Some(if app.store.open {
                crate::views::store::install_again(app, payload)
            } else {
                install(app, name, payload)
            });
        }
        _ => {}
    }
    Some(Task::none())
}

/// The window with `question`, the open one or the last one on its way out.
pub(crate) fn view<'a>(app: &'a App, question: &'a Question, shown: bool) -> Element<'a, Message> {
    let p = tokens::DARK;
    let t = |key: &str| i18n::t(app.language, key);
    let focus = app.shown_focus();
    let name = text(plain(&question.name))
        .size(tokens::TYPE_14)
        .align_x(ui::start(&question.name))
        .line_height(text::LineHeight::Relative(NAME_LINE))
        .shaping(text::Shaping::Advanced)
        .wrapping(text::Wrapping::WordOrGlyph)
        .color(p.fg);
    // The caption says whose words these are: they cannot pass for the app's.
    let name = row![
        container(ui::dialog::line(t("recomp.name"), p)).width(CAPTION),
        container(name)
            .width(Length::Fill)
            .max_height(NAME_LINES * NAME_LINE * tokens::TYPE_14)
            .clip(true),
    ]
    .spacing(GAP);
    let mut body = column![name].spacing(GAP);
    if let Some(more) = &question.more {
        body = body.push(ui::dialog::line(more.clone(), p));
    }
    for (r, row) in question.rows.iter().enumerate() {
        let key = format!("{ROW}{r}");
        let press = (!row.cards.is_empty()).then(|| press(&key));
        let warning = row.warns.then(|| t("recomp.warning"));
        let lit = focus.as_ref() == Some(&key);
        let line = ui::row::disclosure(row.words.clone(), warning, row.open, lit, p, press);
        body = body.push(ui::found(&key, line));
        for (c, card) in row.cards.iter().enumerate().filter(|_| row.open) {
            body = body.push(change_card(
                card,
                &format!("{key}:{c}"),
                focus.as_deref(),
                p,
            ));
        }
    }
    ui::dialog::Window {
        title: question.title.clone(),
        icon: None,
        body: Some(body.into()),
        error: None,
        sent: None,
        load: None,
        answers: choices(app, question),
        prefix: "",
        close: press(DISMISS),
        focus,
        hold: if app.settings_page.dialog_busy {
            ui::dialog::Hold::Runs
        } else {
            ui::dialog::Hold::Free
        },
        shown,
        kind: Default::default(),
        size: app.window_size,
    }
    .view(press)
}

#[cfg(test)]
#[path = "recomp_changes_tests.rs"]
pub(crate) mod tests;
