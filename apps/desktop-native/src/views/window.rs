//! A window as data. Each area says what is in its window; from that one description it is drawn
//! on `ui::dialog::Window`, the pad walks it, and a copy of it stays while the window leaves.
use crate::app::{App, Message};
use crate::focus::{Direction, GroupInfo, Item};
use crate::i18n::tr;
use crate::state::dialogs::{Choice, Shortcut, answers, choice};
use crate::state::menu;
use crate::tokens;
use crate::ui::button::Look;
use crate::ui::dialog::{CLOSE, Hold, Kind, Window};
use crate::ui::{self, field};
use crate::views;
use iced::widget::{column, container, operation, row, stack, svg, text, text_editor};
use iced::{Element, Length, Task};
use std::collections::HashMap;

/// What was typed. It is never written out with the rest of a window.
#[derive(Clone)]
pub(crate) struct Typed(pub String);
impl std::fmt::Debug for Typed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("(typed)")
    }
}

/// One thing in a window's body, from top to bottom.
#[derive(Clone, Debug)]
pub(crate) enum Part {
    Line(String),
    /// A line that changes while the window is open, so that it is said again.
    Status(String),
    Warning(String),
    Waiting(String),
    /// What was read and is shown as it is.
    Report(String),
    Shortcut(Shortcut),
    /// A row of a menu.
    Action(menu::Item),
    Row {
        key: String,
        label: String,
        value: Value,
        tag: Option<&'static str>,
        /// The focus key of the arrow that takes the change back.
        reset: Option<&'static str>,
    },
    /// A store to sign in to: its mark, its name and how it stands. It leads on, unless that
    /// cannot be done now.
    Store {
        key: String,
        name: String,
        logo: String,
        state: String,
        open: bool,
    },
    Button {
        key: String,
        label: String,
        icon: Option<&'static str>,
        look: Look,
        press: Press,
    },
    /// A text box of one line; what is typed goes where the on-screen keyboard's goes.
    Field {
        key: String,
        label: String,
        value: Typed,
        hint: &'static str,
        secret: bool,
    },
    /// A text box of several lines.
    Lines {
        key: &'static str,
        label: String,
        text: text_editor::Content,
        high: f32,
        act: fn(text_editor::Action) -> Message,
    },
    Progress(Option<f64>, String),
    /// Steps by name, and the one that is on.
    Steps(Vec<&'static str>, usize),
    Picture(Picture),
    /// A box of one height for the steps of a sign-in.
    Stage(f32, Vec<Part>),
    /// Two lists beside each other.
    Beside(Vec<Part>, Vec<Part>),
    /// The numbers to pick from by focus key, and the one that was sent.
    Numbers(Vec<(String, u8)>, Option<String>),
    Number(u8),
}

#[derive(Clone, Debug)]
pub(crate) enum Picture {
    /// A code to scan, or the place where it will be.
    Qr(Option<iced::widget::image::Handle>),
    /// An icon in that place.
    Icon(&'static str),
    /// A store's logo, by the name of its picture, and the store's own name.
    Logo(String, String),
    Spinner,
}

/// Whether a button takes a press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Press {
    Takes,
    /// Not while something runs; the focus stays on it.
    Waits,
    /// Shown only, and the pad passes it.
    Never,
}
impl Press {
    pub fn waits(busy: bool) -> Self {
        if busy { Self::Waits } else { Self::Takes }
    }
}

/// A row's list of values, open over the window.
#[derive(Clone, Debug)]
pub(crate) struct List {
    /// The row's focus key.
    pub of: &'static str,
    pub name: String,
    /// The focus key of the value it has.
    pub chosen: String,
    /// The values by focus key; the last one says whether it can be chosen.
    pub options: Vec<(String, String, bool)>,
}

/// What a row shows at its end.
#[derive(Clone, Debug)]
pub(crate) enum Value {
    Switch(bool),
    Plain(String),
    /// Left and Right step it.
    Step(String),
    /// It looks the same and opens its list.
    List(String),
    /// It goes on to a page or a file dialog.
    Opens(String),
}

impl Part {
    pub fn button(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self::Button {
            key: key.into(),
            label: label.into(),
            icon: None,
            look: Look::Secondary,
            press: Press::Takes,
        }
    }
    pub fn row(key: impl Into<String>, label: impl Into<String>, value: Value) -> Self {
        Self::Row {
            key: key.into(),
            label: label.into(),
            value,
            tag: None,
            reset: None,
        }
    }
    pub fn field(
        key: impl Into<String>,
        label: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        Self::Field {
            key: key.into(),
            label: label.into(),
            value: Typed(value.into()),
            hint: "",
            secret: false,
        }
    }

    /// Leaves only as many dots of a secret as it has characters.
    fn hide(&mut self, once: Option<&str>) {
        match self {
            Self::Field {
                key, value, secret, ..
            } if *secret || once == Some(key.as_str()) => {
                value.0 = "•".repeat(value.0.chars().count())
            }
            Self::Stage(_, parts) => parts.iter_mut().for_each(|part| part.hide(once)),
            Self::Beside(first, second) => {
                let both = first.iter_mut().chain(second);
                both.for_each(|part| part.hide(once));
            }
            _ => {}
        }
    }

    /// See `Sheet::acts`.
    fn acts(&self) -> Vec<Act> {
        match self {
            Self::Action(item) if !item.opens || item.danger => {
                vec![(item.key.clone(), item.label.clone(), item.danger)]
            }
            Self::Button {
                key,
                label,
                look,
                press: Press::Takes,
                ..
            } => vec![(key.clone(), label.clone(), *look == Look::Danger)],
            Self::Numbers(numbers, _) => {
                let numbers = numbers.iter();
                numbers
                    .map(|(key, n)| (key.clone(), n.to_string(), true))
                    .collect()
            }
            Self::Stage(_, parts) => parts.iter().flat_map(Self::acts).collect(),
            Self::Beside(first, second) => {
                first.iter().chain(second).flat_map(Self::acts).collect()
            }
            _ => vec![],
        }
    }

    /// Its controls as the pad's rows.
    fn rows(&self) -> Vec<Vec<String>> {
        let all = |parts: &[Part]| parts.iter().flat_map(Part::rows).collect::<Vec<_>>();
        match self {
            Self::Action(item) => vec![vec![item.key.clone()]],
            Self::Store { key, .. } => vec![vec![key.clone()]],
            Self::Row { key, reset, .. } => {
                let reset = reset.iter().map(|key| (*key).to_owned());
                vec![std::iter::once(key.clone()).chain(reset).collect()]
            }
            Self::Button {
                press: Press::Never,
                ..
            } => vec![],
            Self::Button { key, .. } | Self::Field { key, .. } => vec![vec![key.clone()]],
            Self::Lines { key, .. } => vec![vec![(*key).to_owned()]],
            Self::Stage(_, parts) => all(parts),
            Self::Beside(first, second) => [all(first), all(second)].concat(),
            Self::Numbers(numbers, _) => {
                vec![numbers.iter().map(|(key, _)| key.clone()).collect()]
            }
            _ => vec![],
        }
    }
    /// Rows that stand closer to each other than other parts.
    fn close(&self) -> bool {
        matches!(
            self,
            Self::Action(_)
                | Self::Store { .. }
                | Self::Row { .. }
                | Self::Button { .. }
                | Self::Shortcut(_)
        )
    }
}

/// What does something with one press: its focus key, its words, and whether something is lost or
/// a consent given by it.
pub(crate) type Act = (String, String, bool);

#[derive(Clone, Debug, Default)]
pub(crate) struct Sheet {
    pub title: String,
    pub icon: Option<&'static str>,
    pub body: Vec<Part>,
    pub error: Option<String>,
    pub answers: Vec<Choice>,
    /// What the answers' focus keys begin with.
    pub prefix: &'static str,
    /// The focus key whose press closes the window whole. Without one the X does what B does.
    pub close: Option<&'static str>,
    /// Its first answer decides something too: only the X and B are a way out.
    pub decides: bool,
    /// The text box of a code that is used once: it stays in no copy, like a secret.
    pub once: Option<&'static str>,
    /// Closing it would lose what was typed: it is asked first.
    pub asks: bool,
    /// It has the pad while it is open.
    pub list: Option<List>,
    pub hold: Hold,
    pub kind: Kind,
    /// Another's window with the same keys may take its place: no press goes on from one to the
    /// other.
    pub whose: String,
}

impl Sheet {
    /// What stays of it while it leaves.
    pub fn copy(mut self) -> Self {
        let once = self.once;
        self.body.iter_mut().for_each(|part| part.hide(once));
        self
    }
    /// What starts or decides something with one press: its answers but the way out, and such
    /// controls in the body. Rows and text boxes only change the window. Where the way out is the
    /// filled answer, the others lose something or give a consent.
    pub fn acts(&self) -> Vec<Act> {
        let key = |answer: &Choice| format!("{}{}", self.prefix, answer.key);
        // B and the X can have a key of their own beside Cancel.
        let first = self.answers.first().filter(|_| !self.decides).map(key);
        let out = |key: &str| self.close == Some(key) || first.as_deref() == Some(key);
        let answers = self.answers.iter().filter(|answer| !answer.comes);
        let grave = self.decides || self.answers.first().is_some_and(|first| first.initial);
        let answers =
            answers.map(|answer| (key(answer), answer.label.clone(), grave || answer.danger));
        let answers = answers.filter(|act| !out(&act.0));
        self.body
            .iter()
            .flat_map(Part::acts)
            .chain(answers)
            .collect()
    }
    pub fn items(&self, window: iced::Size) -> (Vec<Item>, HashMap<String, GroupInfo>) {
        if let Some(list) = &self.list {
            let free = list.options.iter().filter(|option| option.2);
            let rows: Vec<_> = free.map(|option| vec![option.0.clone()]).collect();
            return ui::dialog::items(&rows, window);
        }
        let rows = self.body.iter().flat_map(Part::rows).collect();
        ui::dialog::layer(rows, self.prefix, &self.answers, self.kind, window)
    }
}

/// The window that is open.
pub(crate) fn current(app: &App) -> Option<Sheet> {
    let over = views::menu::sheet(app).or_else(|| views::dialogs::app::sheet(app));
    if over.is_some() || views::notifications::open(app) {
        return over;
    }
    views::downloads::sheet(app)
        .or_else(|| views::settings::window(app))
        .or_else(|| views::devices::window(app))
        .or_else(|| views::game::window(app))
}

/// "Discard changes?" over it.
pub(crate) fn discard() -> Sheet {
    Sheet {
        title: tr("Discard changes?").into(),
        answers: discards(),
        ..Default::default()
    }
}
fn discards() -> Vec<Choice> {
    let yes = choice("discard-yes", tr("Discard"));
    answers(choice("discard-cancel", tr("Cancel")), Some(yes), None)
}

/// The window has the pad to itself.
pub(crate) fn items(app: &App) -> Option<(Vec<Item>, HashMap<String, GroupInfo>)> {
    let sheet = if app.discarding.is_some() {
        discard()
    } else {
        current(app)?
    };
    Some(sheet.items(app.window_size))
}

/// Asks before what was typed is lost.
pub(crate) fn ask(app: &mut App) -> Task<Message> {
    if app.discarding.is_none() {
        app.discarding = Some(app.focus.focused.clone());
        app.focus.forget_window();
        app.focus.focus("discard-cancel");
    }
    // What is typed now is no longer for the field behind it.
    operation::focus("none")
}

/// What came late in the window behind "Discard changes?" does not take the focus from it: it is
/// for the way back. `asked` had the focus before.
pub(crate) fn keep_question(
    app: &mut App,
    asked: Option<&str>,
    task: Task<Message>,
) -> Task<Message> {
    let own = |key: &str| key.starts_with("discard-") || key == CLOSE;
    if app.discarding.is_none()
        || app.focus.focused.as_deref().is_some_and(own)
        || !app.window_open()
    {
        return task;
    }
    let Some(way_back) = &mut app.discarding else {
        return task;
    };
    let answer = asked.filter(|key| own(key)).unwrap_or("discard-cancel");
    if let Some(late) = app.focus.focused.replace(answer.to_owned()) {
        *way_back = Some(late);
    }
    Task::batch([task, operation::focus("none")])
}

/// A press on `key`, if it closes the window or answers "Discard changes?".
pub(crate) fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    if app.discarding.is_some() {
        if key != "discard-yes" {
            return back(app);
        }
        app.discarding = None;
        if views::library::add::active(app) {
            return Some(views::library::add::discarded(app));
        }
        let close = current(app)?.close?;
        return app.press(close);
    }
    let sheet = current(app)?;
    if key != CLOSE && sheet.close != Some(key) {
        return None;
    }
    if key == CLOSE && sheet.hold == Hold::Runs {
        return Some(Task::none());
    }
    if sheet.asks {
        return Some(ask(app));
    }
    match sheet.close {
        Some(close) if key == CLOSE => app.press(close),
        None => Some(app.navigate(app.input.mode, "back")),
        _ => None,
    }
}

/// B, where it does not simply go one step back.
pub(crate) fn back(app: &mut App) -> Option<Task<Message>> {
    if let Some(focus) = app.discarding.take() {
        app.focus.focused = focus;
        app.library.add.exit = None;
        return Some(Task::none());
    }
    let first = current(app).is_some_and(|sheet| sheet.asks);
    first.then(|| ask(app))
}

/// The open window, or with `left` the last one on its way out.
pub(crate) fn view<'a>(
    app: &'a App,
    sheet: Sheet,
    left: Option<&'a Sheet>,
) -> Element<'a, Message> {
    let list = sheet.list.clone().filter(|_| left.is_none());
    let front = left.is_none() && list.is_none() && app.discarding.is_none();
    let mut window = draw(app, sheet, left, front);
    if let Some(list) = list {
        let of = Some((list.of, &app.choice_anchor));
        let page = ui::motion::layer(window, ui::motion::Effect::ChoicePage(of));
        window = stack![page, options(app, list)].into();
    }
    // Always there, so that it can fade out; not shown, it draws and takes nothing.
    stack![window, draw_discard(app, app.discarding.is_some())].into()
}
pub(crate) fn draw_discard(app: &App, shown: bool) -> Element<'_, Message> {
    let sheet = discard();
    window(
        app,
        sheet,
        shown.then(|| app.shown_focus()).flatten(),
        None,
        shown,
    )
}

fn draw<'a>(
    app: &'a App,
    sheet: Sheet,
    left: Option<&'a Sheet>,
    front: bool,
) -> Element<'a, Message> {
    let focus = app.shown_focus().filter(|_| front || left.is_some());
    let centred = sheet.kind == Kind::Centred;
    let whose = sheet.whose.clone();
    let title = sheet.title.clone();
    let mut parts = vec![];
    let mut near = false;
    let gap = if centred {
        tokens::SPACE_6
    } else {
        tokens::SPACE_4
    };
    let place = Place {
        app,
        title: &title,
        focus: focus.as_deref(),
        left,
        centred,
    };
    for (i, part) in sheet.body.iter().enumerate() {
        if i > 0 {
            let gap = if near && part.close() {
                tokens::SPACE_2
            } else {
                gap
            };
            parts.push(iced::widget::Space::new().height(gap).into());
        }
        near = part.close();
        parts.push(place.draw(part));
    }
    let body = (!parts.is_empty()).then(|| column(parts).width(Length::Fill).into());
    let shown = left.is_none();
    let view = window(app, sheet, focus, body, shown);
    ui::motion::entry(whose, view)
}

fn window<'a>(
    app: &'a App,
    sheet: Sheet,
    focus: Option<String>,
    body: Option<Element<'a, Message>>,
    shown: bool,
) -> Element<'a, Message> {
    // `confirm` finds what it closes; without a key of its own it is B.
    let close = if sheet.close.is_some() {
        Message::Window(CLOSE.into())
    } else {
        Message::CLOSE
    };
    Window {
        title: sheet.title,
        icon: sheet.icon,
        body,
        error: sheet.error,
        answers: sheet.answers,
        prefix: sheet.prefix,
        close,
        focus,
        hold: sheet.hold,
        shown,
        kind: sheet.kind,
        size: app.window_size,
    }
    .view(|key| Message::Window(key.to_owned()))
}

/// The text of a box of several lines, which its field borrows from the app.
fn typed<'a>(app: &'a App, key: &str) -> Option<&'a text_editor::Content> {
    let panel = app.panel.as_ref()?;
    if key == "panel:env:args" {
        return Some(&panel.maintenance.registration.arguments);
    }
    Some(&panel.field.as_ref()?.lines)
}

fn options<'a>(app: &'a App, list: List) -> Element<'a, Message> {
    let (mut keys, mut options) = (vec![], vec![]);
    for (key, label, works) in list.options {
        options.push(ui::choice::Choice {
            chosen: key == list.chosen,
            works,
            ..ui::choice::Choice::new(label)
        });
        keys.push(key);
    }
    let focused = app.focus.focused.as_ref();
    let options = ui::choice::Options {
        focused: keys.iter().position(|key| Some(key) == focused),
        options,
        fill: f32::from(app.input.mode.shows_focus()),
        palette: tokens::DARK,
    };
    const PLACE: &str = "window-option:";
    let place = |place: &str| place.strip_prefix(PLACE)?.parse::<usize>().ok();
    let hot = |option: Element<'a, Message>, at: &str| match place(at) {
        Some(at) => ui::found(&keys[at], option),
        None => option,
    };
    options.open(
        ui::choice::At::Anchor(&app.choice_anchor),
        &list.name,
        PLACE,
        hot,
        |at| Message::Window(keys[at].clone()),
        Message::CLOSE,
    )
}

/// A control by its focus key. Rows come and go, so a press is for this key alone, whatever stands
/// in its place at the release.
fn hot<'a>(key: &str, control: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    ui::motion::entry(key, ui::found(key, control))
}

struct Place<'a, 's> {
    app: &'a App,
    title: &'s str,
    focus: Option<&'s str>,
    left: Option<&'a Sheet>,
    centred: bool,
}

impl<'a> Place<'a, '_> {
    fn list(&self, parts: &[Part], gap: f32) -> iced::widget::Column<'a, Message> {
        column(parts.iter().map(|part| self.draw(part))).spacing(gap)
    }

    fn draw(&self, part: &Part) -> Element<'a, Message> {
        let p = tokens::DARK;
        let press = |key: &str| Message::Window(key.to_owned());
        let lit = |key: &str| self.focus == Some(key);
        match part {
            Part::Line(words) if self.centred => ui::dialog::centered(words.clone(), p.muted),
            Part::Line(words) => line(words, p.muted),
            Part::Status(words) => {
                let said = words.clone();
                let line = self.draw(&Part::Line(words.clone()));
                crate::accessibility::status(line, || said)
            }
            Part::Warning(words) => {
                let icon = ui::icon("shield-alert", tokens::ICON, p.warn);
                let line = row![icon, line(words, p.warn)].spacing(tokens::SPACE_2);
                line.align_y(iced::Alignment::Center).into()
            }
            Part::Waiting(words) => {
                let line = container(ui::loading::waiting(words.clone(), p));
                line.center_x(Length::Fill).into()
            }
            Part::Report(words) => text(words.clone())
                .size(tokens::TYPE_12)
                .width(Length::Fill)
                .color(p.fg)
                .into(),
            Part::Shortcut(line) => ui::hints::shortcut(line.clone(), &self.app.family, p),
            Part::Action(item) => {
                let row = ui::button::menu_row(item, lit(&item.key), p, press(&item.key));
                hot(&item.key, row)
            }
            Part::Store {
                key,
                name,
                logo,
                state,
                open,
            } => {
                let mark = ui::cover::source_mark(logo, tokens::SPACE_6);
                let row = ui::row::Row {
                    lead: Some((mark.into(), 0.)),
                    ..ui::row::Row::new(name.clone(), ui::row::End::opens(state.clone()), lit(key))
                };
                hot(key, row.view(p, open.then(|| press(key))))
            }
            Part::Row {
                key,
                label,
                value,
                tag,
                reset,
            } => {
                let reset = reset.map(|key| {
                    let arrow = ui::row::reset(lit(key), p, press(key));
                    hot(key, arrow)
                });
                let beside = field::Beside {
                    tag: *tag,
                    reset,
                    ..Default::default()
                };
                let step = |by: i64| {
                    let to = if by < 0 {
                        Direction::Left
                    } else {
                        Direction::Right
                    };
                    Message::Step(key.clone(), to)
                };
                let (value, steps) = match value {
                    Value::Switch(on) => (field::Value::Switch(key, *on), false),
                    Value::Plain(words) => (field::Value::Plain(words), false),
                    Value::Step(words) => (field::Value::Choice(words), true),
                    Value::List(words) => (field::Value::Choice(words), false),
                    Value::Opens(words) => (field::Value::Path(words), false),
                };
                let step: Option<&dyn Fn(i64) -> Message> = if steps { Some(&step) } else { None };
                let row = field::interactive(label, beside, value, lit(key), p, press(key), step);
                hot(key, row)
            }
            Part::Button {
                key,
                label,
                icon,
                look,
                press: takes,
            } => {
                let press = (*takes == Press::Takes).then(|| press(key));
                let button = ui::button::action(label.clone(), *icon, *look, lit(key), p, press);
                hot(key, button)
            }
            Part::Field {
                key,
                label,
                value,
                hint,
                secret,
            } => {
                let live = self
                    .left
                    .is_none()
                    .then(|| crate::osk::field(self.app, key));
                let live = live.flatten().map(|field| {
                    // Enter on it, when it has none of its own.
                    let enter = Message::Navigate(crate::input::InputMode::Keyboard, "confirm");
                    (field.input, field.submit.unwrap_or(enter))
                });
                let entry = field::Entry {
                    key,
                    label,
                    // The title says it already.
                    caption: *label != self.title,
                    value: &value.0,
                    hint,
                    secret: *secret,
                    focused: lit(key),
                    centred: self.centred,
                };
                hot(key, entry.view(p, live))
            }
            Part::Lines {
                key,
                label,
                high,
                act,
                ..
            } => {
                // On its way out the window has its own copy.
                let kept = self.left.and_then(|sheet| {
                    sheet.body.iter().find_map(|part| match part {
                        Part::Lines { text, .. } => Some(text),
                        _ => None,
                    })
                });
                let Some(content) = kept.or_else(|| typed(self.app, key)) else {
                    return column![].into();
                };
                let entry = crate::accessibility::entry(
                    field::lines(content, lit(key), p)
                        .id(*key)
                        .height(*high)
                        .on_action(*act),
                    label,
                    accesskit::Role::MultilineTextInput,
                    crate::accessibility::enabled()
                        .then(|| content.text())
                        .as_deref(),
                    true,
                );
                let entry = hot(key, entry);
                if *label == self.title {
                    return entry;
                }
                column![line(label, p.fg), entry]
                    .spacing(tokens::SPACE_2)
                    .into()
            }
            Part::Progress(fraction, words) => {
                let bar = ui::progress::bar(*fraction, ui::progress::Look::Bar, false, p);
                let said = words.clone();
                crate::accessibility::progress(bar, "window-progress", || said, *fraction)
            }
            Part::Steps(names, at) => views::library::steps::steps(names, *at, p),
            Part::Picture(picture) => {
                let size = tokens::SQUARE_CARD + tokens::SPACE_4;
                let spinner = || ui::loading::spinner(tokens::SPACE_8, p.muted, 0.);
                let tile = matches!(picture, Picture::Qr(_) | Picture::Icon(_));
                let picture: Element<'a, Message> = match picture {
                    Picture::Qr(Some(code)) => iced::widget::image(code.clone())
                        .width(size)
                        .height(size)
                        .border_radius(tokens::RADIUS_CONTROL)
                        .into(),
                    Picture::Icon(name) => ui::icon(name, tokens::SPACE_10, p.muted).into(),
                    Picture::Logo(logo, store) => {
                        let logo = svg(ui::cover::source_logo(logo))
                            .width(tokens::SPACE_12)
                            .height(tokens::SPACE_12);
                        crate::accessibility::mark(logo.into(), || {
                            crate::accessibility::Spec::new(accesskit::Role::Image, store.as_str())
                        })
                    }
                    Picture::Qr(None) | Picture::Spinner => spinner(),
                };
                if tile {
                    let tile = container(picture).center(size);
                    return tile
                        .style(move |_| container::Style {
                            background: Some(p.raised.into()),
                            border: iced::Border::default().rounded(tokens::RADIUS_CONTROL),
                            ..Default::default()
                        })
                        .into();
                }
                container(picture)
                    .center_x(Length::Fill)
                    .center_y(tokens::SIGN_IN_VISUAL)
                    .into()
            }
            Part::Stage(high, parts) => {
                let parts = self
                    .list(parts, tokens::SPACE_3)
                    .align_x(iced::Alignment::Center);
                container(container(parts).center(Length::Fill))
                    .height(*high)
                    .width(Length::Fill)
                    .padding(tokens::SPACE_5 + tokens::LINE)
                    .style(move |_| container::Style {
                        background: Some(tokens::mix(p.bg, p.surface, 0.25).into()),
                        border: iced::Border {
                            radius: tokens::RADIUS_CARD.into(),
                            width: tokens::LINE,
                            color: p.line,
                        },
                        ..Default::default()
                    })
                    .into()
            }
            Part::Beside(first, second) => {
                let first = self.list(first, tokens::SPACE_1);
                let first = first.width(tokens::TILE_WIDTH - tokens::SPACE_12);
                let second = self.list(second, tokens::SPACE_2).width(Length::Fill);
                row![first, second].spacing(tokens::SPACE_3).into()
            }
            Part::Numbers(numbers, sent) => {
                let numbers = numbers.iter().map(|(key, number)| {
                    let picked = sent.as_ref() == Some(key);
                    let (dim, press) = (sent.is_some() && !picked, press(key));
                    let press = sent.is_none().then_some(press);
                    let circle = ui::number::choice(*number, lit(key), picked, dim, p, press);
                    hot(key, circle)
                });
                container(row(numbers).spacing(tokens::SPACE_6))
                    .center_x(Length::Fill)
                    .into()
            }
            Part::Number(number) => {
                let (circle, said) = (ui::number::shown(*number, p), format!("{number:02}"));
                let circle = container(circle).center_x(Length::Fill);
                crate::accessibility::status(circle, || said)
            }
        }
    }
}

/// A line of a window's body.
fn line<'a>(words: &str, ink: iced::Color) -> Element<'a, Message> {
    text(ui::words(words))
        .size(tokens::TYPE_14)
        .align_x(ui::start(words))
        .shaping(text::Shaping::Advanced)
        .line_height(text::LineHeight::Relative(1.65))
        .color(ink)
        .into()
}

/// What the pad walks in the open window, without the X.
#[cfg(test)]
pub(crate) fn keys(app: &App) -> Vec<String> {
    let (items, _) = items(app).expect("a window is open");
    let keys = items.into_iter().map(|item| item.key);
    keys.filter(|key| key != CLOSE).collect()
}
