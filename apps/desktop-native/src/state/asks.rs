//! The hosts' questions: what each host lists, which of them show by themselves, and
//! what an answer leads to. This device's own host is read on its control socket, a paired
//! host on its routes, and only after this app started something there. No iced types.
use crate::i18n::{Language, t, t_with};
use crate::state::banners::{Action, Kind, Severity, Toast};
use crate::state::game_page;
use crate::state::game_panel::fields;
use mygs_page::question::{AskChoice, Question, Role};
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};

const ROUTE: &str = "/mygs/v1/asks";
/// The notification key of a question; its action kind may still be an older one.
const KEY: &str = "ask:";

/// A question's host ("local" or a paired host's id) and its id there.
pub type Id = (String, String);

/// How a question shows by itself. A word this build does not know is `Open`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Window,
    /// A toast with the answers.
    Answers,
    /// A toast with Open alone.
    Open,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub id: Id,
    pub revision: u64,
    /// The host's library id of the game it is about.
    game: Option<String>,
    game_title: Option<String>,
    created: f64,
    hold: bool,
    /// This device caused it.
    mine: bool,
    form: Option<Form>,
    pub question: Question,
}

impl Ask {
    /// A served record. One without a question is only `locked` to its host, and shows nowhere.
    fn read(host: &str, v: &Value) -> Option<Self> {
        let text = |key: &str| v[key].as_str().map(str::to_owned);
        Some(Self {
            id: (host.to_owned(), text("id")?),
            revision: v["revision"].as_u64()?,
            game: text("game"),
            game_title: text("game_title"),
            created: v["created"].as_f64().unwrap_or_default(),
            hold: v["hold"] == true,
            mine: v["mine"] == true,
            form: v["present"].as_str().map(|word| match word {
                "window" => Form::Window,
                "toast" => Form::Answers,
                _ => Form::Open,
            }),
            question: serde_json::from_value(v["question"].clone()).ok()?,
        })
    }

    /// The library key of its game.
    pub fn game_key(&self) -> Option<String> {
        Some(format!("{}:{}", self.id.0, self.game.as_ref()?))
    }

    fn dangerous(&self) -> bool {
        self.question.choices.iter().any(|c| c.role == Role::Danger)
    }

    fn card(&self) -> Card {
        let mut answers: Vec<&AskChoice> = match self.form {
            Some(Form::Answers) => self.question.choices.iter().collect(),
            _ => Vec::new(),
        };
        // The safe answer is the default one; it leads and is the filled button.
        answers.sort_by_key(|c| !c.default);
        Card {
            id: self.id.clone(),
            game: self.game_key(),
            title: self.question.title.clone(),
            body: self.question.body.clone(),
            answers: answers
                .into_iter()
                .map(|c| (c.id.clone(), c.label.clone()))
                .collect(),
        }
    }

    fn toast(&self, notice: Option<&String>) -> Toast {
        let title = &self.question.title;
        let game = self.game_title.as_ref();
        Toast {
            about: None,
            id: toast_id(&self.id),
            message: game.map_or_else(|| title.clone(), |game| format!("{game}: {title}")),
            kind: Kind::NeedsOwner,
            severity: if self.dangerous() {
                Severity::Warning
            } else {
                Severity::Info
            },
            count: 1,
            action: Some(Action::Ask(self.card())),
            time: self.created,
            host_id: notice.cloned(),
        }
    }
}

pub fn toast_id((host, id): &Id) -> String {
    format!("ask-{host}-{id}")
}

/// A question as its toast and its card in the list show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub id: Id,
    /// The library key of its game.
    pub game: Option<String>,
    pub title: String,
    pub body: Option<String>,
    /// Choice id and label, the safe one first; none when Open is the only button.
    pub answers: Vec<(String, String)>,
}

/// The buttons of a question's toast and card; `None` for any other notification.
pub fn buttons(action: Option<&Action>, language: Language) -> Option<Vec<String>> {
    match action? {
        Action::Ask(card) if !card.answers.is_empty() => {
            Some(card.answers.iter().map(|(_, l)| l.clone()).collect())
        }
        Action::Ask(_) | Action::GroupJoin(_) => Some(vec![t(language, "ask.open")]),
        _ => None,
    }
}

/// The question's window: what it shows and the values given so far.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub ask: Ask,
    /// The answer on its way.
    pub sent: Option<usize>,
    /// The question's items in their served form, each with its `value`.
    items: Vec<Value>,
    language: Language,
    host_name: String,
}

impl Window {
    pub fn new(ask: Ask, language: Language, host_name: String) -> Self {
        let items = ask.question.items.iter().map(|item| {
            let mut item = json!(item);
            item["value"] = item["default"].clone();
            item
        });
        Self {
            items: items.collect(),
            ask,
            sent: None,
            language,
            host_name,
        }
    }

    /// The same question read again keeps what was typed.
    pub fn reread(&mut self, ask: Ask) -> bool {
        let same = self.ask.question == ask.question;
        if same {
            self.ask = ask;
        } else {
            *self = Self::new(ask, self.language, std::mem::take(&mut self.host_name));
        }
        same
    }

    pub fn dangerous(&self) -> bool {
        self.ask.dangerous()
    }

    pub fn lines(&self) -> Vec<String> {
        let about = [&self.ask.game_title, &self.ask.question.body];
        about.into_iter().flatten().cloned().collect()
    }

    pub fn choices(&self) -> &[AskChoice] {
        &self.ask.question.choices
    }

    /// A choice this device may not take says where it can be taken.
    pub fn label(&self, choice: &AskChoice) -> String {
        if self.sent.and_then(|at| self.choices().get(at)) == Some(choice) {
            return t(self.language, "ask.working");
        }
        if !choice.locked {
            return choice.label.clone();
        }
        let vars = [("answer", &*choice.label), ("host", &*self.host_name)];
        t_with(self.language, "ask.lockedOn", &vars)
    }

    /// Focus opens on the default, or on another choice that is neither locked nor dangerous.
    pub fn initial(&self) -> Option<usize> {
        let free = |c: &AskChoice| !c.locked && c.role != Role::Danger;
        let choices = self.choices();
        choices
            .iter()
            .position(|c| c.default && free(c))
            .or_else(|| choices.iter().position(free))
    }

    fn page(&self) -> Value {
        json!({"sections": [{"items": self.items}]})
    }

    /// The items shown now, by their place in the question.
    pub fn items(&self) -> Vec<(usize, &Value)> {
        let page = self.page();
        let shown = |(_, item): &(usize, &Value)| fields::visible(&page, item);
        self.items.iter().enumerate().filter(shown).collect()
    }

    pub fn item(&self, at: usize) -> Option<&Value> {
        self.items.get(at)
    }

    pub fn step(&mut self, at: usize, by: i32) {
        if let Some(item) = self.items.get_mut(at)
            && let Some(next) = fields::step(item, by)
        {
            item["value"] = next;
        }
    }

    pub fn write(&mut self, at: usize, text: &str) {
        if let Some(item) = self.items.get_mut(at) {
            let limit = item["max_len"].as_u64().unwrap_or(u64::MAX) as usize;
            item["value"] = json!(text.chars().take(limit).collect::<String>());
        }
    }

    /// What the shown items say; one left empty is the host's own default.
    fn values(&self) -> Map<String, Value> {
        self.items()
            .into_iter()
            .filter(|(_, item)| !item["value"].is_null())
            .filter_map(|(_, item)| Some((item["id"].as_str()?.to_owned(), item["value"].clone())))
            .collect()
    }
}

/// The game a question is looked for, right after something this app started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    Uninstalled(String),
    /// Its launch was refused: with no question the refusal shows as it is.
    Refused(String),
}

impl Want {
    /// Whether it is this question about `game`; `None` for one only its own host shows.
    fn is(&self, game: Option<&str>, question: Option<&str>) -> bool {
        let (wanted, ids): (_, &[&str]) = match self {
            Want::Uninstalled(game) => (game, &["saves-not-uploaded", "saves-no-cloud"]),
            Want::Refused(game) => (game, &["runtime-missing"]),
        };
        game == Some(wanted) && question.is_none_or(|id| ids.contains(&id))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    /// A host's questions, read when `epoch` was current.
    Listed {
        host: String,
        epoch: u64,
        want: Option<Want>,
    },
    Read(Id),
    Answered(Id),
    /// The question before this Play.
    Launch(u64),
}

/// One bridge call.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub op: &'static str,
    pub payload: Value,
    pub then: Then,
}

fn request(host: &str, op: &'static str, rest: &str, fields: Value, then: Then) -> Request {
    if host == "local" {
        let payload = fields;
        return Request { op, payload, then };
    }
    let method = match op {
        "ask.answer" | "ask.launch" => "POST",
        _ => "GET",
    };
    let path = format!("{ROUTE}{rest}");
    let payload = json!({"hostId": host, "method": method, "path": path, "body": fields});
    Request {
        op: "feature",
        payload,
        then,
    }
}

/// What an answer's reply leads to.
#[derive(Clone, Debug, PartialEq)]
pub enum Next {
    Closed {
        /// Where the saves were kept, on this host only.
        kept: Option<String>,
        message: Option<String>,
        /// The game key to press Play for again.
        play: Option<String>,
    },
    /// The question that follows in its place.
    Follows(Box<Ask>),
    /// Refused with this code: the question is open and is read again.
    Refused(String),
}

/// The list read for `Want` found nothing, a question, or one only its own host shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Nothing,
    Question(Id),
    OnHost(String),
}

/// A Play that waits for its game's question. Its start goes out once, as it was pressed.
#[derive(Debug)]
struct Waiting {
    press: u64,
    game: String,
    start: Vec<game_page::Request>,
    /// The question whose window it waits for.
    question: Option<Id>,
    go: bool,
    /// When it was pressed, on the wall clock: the limit's own clock stops in sleep.
    pressed: f64,
    /// Its question was answered on another device.
    elsewhere: bool,
    /// The app was closed, or another game took its place, since the press.
    gone: bool,
}

/// Longer than this from the press to its start, with no question shown, is a machine that slept.
const SLEPT_MS: f64 = 30_000.;

/// The situation a held Play is checked against before it starts.
#[derive(Clone, Copy, Debug, Default)]
pub struct Now<'a> {
    /// Milliseconds on the wall clock.
    pub wall: f64,
    /// A game is played on this device.
    pub playing: bool,
    /// The app is quitting, or asks whether to.
    pub leaving: bool,
    pub focused: bool,
    /// The question on screen.
    pub shown: Option<&'a Id>,
}

impl Now<'_> {
    /// Nothing else has taken the screen: also asked before an answer presses Play again.
    pub fn free(&self) -> bool {
        !self.playing && !self.leaving
    }
}

/// What becomes of a held Play.
#[derive(Debug, PartialEq)]
pub enum Held {
    Waits,
    Starts(Vec<game_page::Request>),
    /// Never sent; its question stays in the list while it is open.
    Dropped,
}

impl Waiting {
    /// `None` while it waits; else whether it still starts.
    fn starts(&self, now: &Now) -> Option<bool> {
        if self.gone {
            return Some(false);
        }
        let closed = self.question.is_some() && self.question.as_ref() != now.shown;
        if !self.go && !closed {
            return None;
        }
        let slept = self.question.is_none() && now.wall - self.pressed > SLEPT_MS;
        let unseen = self.elsewhere && !now.focused;
        Some(now.free() && !slept && !unseen)
    }
}

#[derive(Debug, Default)]
pub struct Asks {
    /// Every host's open questions, newest first.
    open: Vec<Ask>,
    /// Shown once by themselves already.
    shown: HashSet<Id>,
    /// Not started by this app: they never show as a window by themselves.
    older: HashSet<Id>,
    /// Hosts whose questions this app has looked at.
    looked: HashSet<String>,
    /// The host's notification of a question, by question id.
    notices: HashMap<String, String>,
    due: BTreeSet<String>,
    reading: HashSet<String>,
    answering: HashSet<Id>,
    waiting: Option<Waiting>,
    presses: u64,
    /// Games whose question before Play came too late: it is no window afterwards.
    late: HashSet<String>,
    /// Counts answers: a list read before one may still hold the question it closed.
    epoch: u64,
    changed: bool,
}

impl Asks {
    pub fn get(&self, id: &Id) -> Option<&Ask> {
        self.open.iter().find(|a| a.id == *id)
    }

    /// The open question about the game with this library key.
    pub fn about(&self, game: &str) -> Option<&Ask> {
        self.open
            .iter()
            .find(|a| a.game_key().as_deref() == Some(game))
    }

    pub fn answering(&self, id: &Id) -> bool {
        self.answering.contains(id)
    }

    /// This host's notifications were read. Its questions are read while it has any, and those
    /// of another host while this app holds one of them.
    pub fn noticed(&mut self, reply: &Value) {
        let listed = reply["notifications"].as_array().into_iter().flatten();
        self.notices = listed
            .filter(|n| n["resolved"] != true)
            .filter_map(|n| {
                let ask = n["key"].as_str()?.strip_prefix(KEY)?;
                Some((ask.to_owned(), n["id"].as_str()?.to_owned()))
            })
            .collect();
        self.due.extend(self.open.iter().map(|a| a.id.0.clone()));
        if self.notices.is_empty() {
            self.looked.insert("local".into());
        } else {
            self.due.insert("local".into());
        }
    }

    pub fn take_reads(&mut self, language: Language) -> Vec<Request> {
        let free = |host: &&String| !self.reading.contains(*host);
        let hosts: Vec<String> = self.due.iter().filter(free).cloned().collect();
        self.due.retain(|host| !hosts.contains(host));
        self.reading.extend(hosts.iter().cloned());
        let read = |host: &String| self.list(host, None, language);
        hosts.iter().map(read).collect()
    }

    pub fn list(&self, host: &str, want: Option<Want>, language: Language) -> Request {
        let then = Then::Listed {
            host: host.to_owned(),
            epoch: self.epoch,
            want,
        };
        let fields = json!({"locale": language.tag()});
        request(host, "ask.list", "", fields, then)
    }

    pub fn read(&self, id: &Id, language: Language) -> Request {
        let mut fields = json!({"locale": language.tag()});
        if id.0 == "local" {
            fields["id"] = json!(id.1);
        }
        let rest = format!("/{}", id.1);
        request(&id.0, "ask.get", &rest, fields, Then::Read(id.clone()))
    }

    /// A list; `false` when an answer came between, so it has to be read again. A failed read
    /// changes nothing: an older host has no questions, and an offline one keeps those known.
    pub fn listed(
        &mut self,
        host: &str,
        epoch: u64,
        result: &Result<Value, Value>,
        want: Option<&Want>,
    ) -> bool {
        if want.is_none() {
            self.reading.remove(host);
        }
        if epoch != self.epoch {
            self.due.insert(host.to_owned());
            return false;
        }
        let Ok(reply) = result else {
            return true;
        };
        let mut open: Vec<Ask> = reply["asks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| Ask::read(host, v))
            .collect();
        let first = self.looked.insert(host.to_owned());
        if first || host != "local" {
            let started =
                |a: &&Ask| want.is_some_and(|w| w.is(a.game.as_deref(), Some(&a.question.id)));
            let older = open.iter().filter(|a| !started(a));
            self.older.extend(older.map(|a| a.id.clone()));
        }
        let late = |a: &&Ask| a.game_key().is_some_and(|key| self.late.contains(&key));
        let late: Vec<Id> = open.iter().filter(late).map(|a| a.id.clone()).collect();
        self.older.extend(late);
        // The host hides a question while it is answered.
        let answering = &self.answering;
        self.open.retain(|a| {
            a.id.0 != host || (answering.contains(&a.id) && open.iter().all(|n| n.id != a.id))
        });
        self.open.append(&mut open);
        self.settle();
        true
    }

    /// The question of `want` in a host's list.
    pub fn find(&self, host: &str, want: &Want, reply: &Result<Value, Value>) -> Found {
        let wanted = |v: &&Value| want.is(v["game"].as_str(), v["question"]["id"].as_str());
        let listed = reply.as_ref().ok().and_then(|r| r["asks"].as_array());
        let Some(record) = listed.and_then(|asks| asks.iter().find(wanted)) else {
            return Found::Nothing;
        };
        if let Some(ask) = Ask::read(host, record) {
            return Found::Question(ask.id);
        }
        let on = record["locked"].as_str().filter(|on| !on.is_empty());
        on.map_or(Found::Nothing, |on| Found::OnHost(on.to_owned()))
    }

    /// One question read again; `None` when it is over. A read that failed opens the answers
    /// too: the host checks the question's state and revision itself.
    pub fn reread(&mut self, id: &Id, result: Result<Value, Value>) -> Option<&Ask> {
        match result {
            Ok(reply) => {
                if let Some(ask) = Ask::read(&id.0, &reply["ask"]) {
                    self.put(ask);
                }
            }
            Err(error) if over(&error) => self.close(id),
            Err(_) => {}
        }
        self.answering.remove(id);
        self.get(id)
    }

    fn put(&mut self, ask: Ask) {
        self.open.retain(|a| a.id != ask.id);
        self.open.push(ask);
        self.settle();
    }

    fn close(&mut self, id: &Id) {
        self.open.retain(|a| a.id != *id);
        self.settle();
    }

    fn settle(&mut self) {
        self.open.sort_by(|a, b| b.created.total_cmp(&a.created));
        self.changed = true;
    }

    /// The entries of the list and the toasts, when they may have changed.
    pub fn take_toasts(&mut self) -> Option<Vec<Toast>> {
        let toasts = |a: &Ask| a.toast(self.notices.get(&a.id.1).filter(|_| a.id.0 == "local"));
        std::mem::take(&mut self.changed).then(|| self.open.iter().map(toasts).collect())
    }

    /// What shows by itself now, oldest first, each question once. A window waits until
    /// `free`: nothing else is open.
    pub fn take_shows(&mut self, free: bool) -> (Option<Id>, Vec<Id>) {
        let (mut window, mut toasts) = (None, Vec::new());
        for ask in self.open.iter().rev() {
            if ask.hold || self.shown.contains(&ask.id) || self.answering(&ask.id) {
                continue;
            }
            match ask.form {
                Some(Form::Window) if !self.older.contains(&ask.id) => {
                    if free && window.is_none() {
                        window = Some(ask.id.clone());
                    }
                }
                Some(_) => toasts.push(ask.id.clone()),
                None => {}
            }
        }
        self.shown.extend(window.iter().chain(&toasts).cloned());
        (window, toasts)
    }

    // ---- Before Play ----

    /// Holds a Play back for its game's question; the press names its reply and its limit.
    pub fn before_play(
        &mut self,
        host: &str,
        game: &str,
        start: Vec<game_page::Request>,
        language: Language,
        wall: f64,
    ) -> (u64, Request) {
        self.presses += 1;
        let press = self.presses;
        let key = format!("{host}:{game}");
        self.late.remove(&key);
        self.waiting = Some(Waiting {
            press,
            game: key,
            start,
            question: None,
            go: false,
            pressed: wall,
            elsewhere: false,
            gone: false,
        });
        let fields = json!({"game": game, "locale": language.tag()});
        let then = Then::Launch(press);
        (press, request(host, "ask.launch", "/launch", fields, then))
    }

    pub fn holds_play(&self) -> bool {
        self.waiting.is_some()
    }

    /// The game whose Play is held, and its question once its window shows.
    pub fn held(&self) -> Option<(&str, Option<&Id>)> {
        let waiting = self.waiting.as_ref()?;
        Some((&waiting.game, waiting.question.as_ref()))
    }

    /// The held Play never starts.
    pub fn abandon_play(&mut self) {
        if let Some(waiting) = &mut self.waiting {
            waiting.gone = true;
        }
    }

    /// Its question was closed by an answer on another device.
    pub fn answered_elsewhere(&mut self, id: &Id) {
        if let Some(waiting) = self
            .waiting
            .as_mut()
            .filter(|w| w.question.as_ref() == Some(id))
        {
            waiting.elsewhere = true;
        }
    }

    fn unanswered(&mut self, press: u64) -> Option<&mut Waiting> {
        let waiting = |w: &&mut Waiting| w.press == press && w.question.is_none() && !w.go;
        self.waiting.as_mut().filter(waiting)
    }

    /// The reply of `ask.launch`: the question whose window Play waits for. A toast can leave
    /// by itself, so Play never waits for one; a late reply says nothing at all.
    pub fn launch_reply(
        &mut self,
        press: u64,
        result: &Result<Value, Value>,
        wall: f64,
    ) -> Option<Id> {
        let waiting = self.unanswered(press)?;
        let host = waiting
            .game
            .split(':')
            .next()
            .unwrap_or_default()
            .to_owned();
        let served = result.as_ref().ok();
        let Some(ask) = served.and_then(|reply| Ask::read(&host, &reply["ask"])) else {
            waiting.go = true;
            let game = waiting.game.clone();
            self.late.insert(game);
            return None;
        };
        let slept = wall - waiting.pressed > SLEPT_MS;
        let window = ask.form == Some(Form::Window) && !slept;
        if window {
            waiting.question = Some(ask.id.clone());
        } else {
            waiting.go = true;
        }
        if slept {
            self.older.insert(ask.id.clone());
        }
        let id = ask.id.clone();
        // A list read before the question was posted does not have it.
        self.epoch += 1;
        self.put(ask);
        window.then_some(id)
    }

    /// No reply in time: Play goes on, and the question waits in the list.
    pub fn launch_timeout(&mut self, press: u64) {
        if let Some(waiting) = self.unanswered(press) {
            waiting.go = true;
            let game = waiting.game.clone();
            self.late.insert(game);
        }
    }

    /// The held start, once: after the question's window is gone, or at once when there is
    /// none to wait for, and only if `Waiting::starts` still allows it.
    pub fn take_start(&mut self, now: &Now) -> Held {
        match self.waiting.as_ref().and_then(|w| w.starts(now)) {
            None => Held::Waits,
            Some(starts) => match self.waiting.take() {
                Some(waiting) if starts => Held::Starts(waiting.start),
                _ => Held::Dropped,
            },
        }
    }

    /// It is in front of the person now.
    pub fn seen(&mut self, id: &Id) {
        self.shown.insert(id.clone());
    }

    /// The person answered with `choice`, with `window`'s values when it was open.
    pub fn answer(
        &mut self,
        id: &Id,
        choice: &str,
        window: Option<&Window>,
        language: Language,
    ) -> Option<Request> {
        let ask = window.map_or_else(|| self.get(id), |w| Some(&w.ask))?;
        let offered = |c: &AskChoice| c.id == choice && !c.locked;
        if self.answering(id) || !ask.question.choices.iter().any(offered) {
            return None;
        }
        let mut fields =
            json!({"revision": ask.revision, "choice": choice, "locale": language.tag()});
        if id.0 == "local" {
            fields["id"] = json!(id.1);
        }
        if let Some(values) = window.map(Window::values).filter(|v| !v.is_empty()) {
            fields["values"] = Value::Object(values);
        }
        self.answering.insert(id.clone());
        let rest = format!("/{}/answer", id.1);
        let then = Then::Answered(id.clone());
        Some(request(&id.0, "ask.answer", &rest, fields, then))
    }

    /// The host did not take the answer ([`not_taken`]): another one may be given at once.
    pub fn release(&mut self, id: &Id) {
        self.answering.remove(id);
        self.seen(id);
    }

    /// The answer's reply. After `Refused` the question is read again. Nothing answers it before
    /// that, but its window when the host did not take the answer (`release`).
    pub fn answered(&mut self, id: &Id, result: Result<Value, Value>) -> Next {
        self.epoch += 1;
        let closed = |kept, message, play| Next::Closed {
            kept,
            message,
            play,
        };
        let reply = match result {
            Ok(reply) if reply["done"] == "upload-failed" => {
                return Next::Refused("upload-failed".into());
            }
            Ok(reply) => reply,
            Err(error) if over(&error) => {
                self.answering.remove(id);
                self.close(id);
                return closed(None, None, None);
            }
            Err(error) => {
                // A question that changed shows again; the others were seen already.
                let code = error["code"].as_str();
                if matches!(code, None | Some("ask-changed")) {
                    self.shown.remove(id);
                }
                // Nobody knows how it ended. When the host asks again later, that is a toast.
                if code.is_none() {
                    self.older.insert(id.clone());
                }
                return Next::Refused(error["code"].as_str().unwrap_or_default().to_owned());
            }
        };
        self.answering.remove(id);
        if let Some(next) = Ask::read(&id.0, &reply["next"]) {
            self.seen(&next.id);
            self.put(next.clone());
            return Next::Follows(Box::new(next));
        }
        // Play goes on only on the device that pressed it.
        let game = self.get(id).filter(|a| a.mine).and_then(Ask::game_key);
        self.close(id);
        let text = |key: &str| reply[key].as_str().map(str::to_owned);
        let play = game.filter(|_| reply["then"] == "play");
        closed(text("kept"), text("message"), play)
    }
}

/// Answered already, or gone: the question closes without a word.
fn over(error: &Value) -> bool {
    matches!(
        error["code"].as_str(),
        Some("ask-answered" | "ask-unknown" | "not-found")
    )
}

/// The host refused the answer before it took it, so the question and its revision are as they
/// were. A failed action or upload raised the revision, and a changed question has another one.
pub fn not_taken(code: &str) -> bool {
    matches!(
        code,
        "value-invalid"
            | "choice-not-offered"
            | "own-request"
            | "remote-install-off"
            | "remote-uninstall-off"
    )
}

/// A refused answer in words, from its code alone.
pub fn refusal(language: Language, code: &str) -> String {
    t(
        language,
        match code {
            "ask-changed" => "ask.refused.changed",
            "action-failed" => "ask.refused.failed",
            "upload-failed" => "ask.refused.upload",
            "own-request" => "ask.refused.ownRequest",
            "choice-not-offered" => "ask.refused.notOffered",
            "value-invalid" => "ask.refused.value",
            "remote-install-off" => "failure.remoteInstallOff",
            "remote-uninstall-off" => "failure.remoteUninstallOff",
            "storage" => "ask.refused.storage",
            _ => "ask.refused.other",
        },
    )
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// `ask` as the question `question`, asked on another device.
    pub fn elsewhere(mut ask: Value, question: &str) -> Value {
        ask["mine"] = json!(false);
        ask["question"]["id"] = json!(question);
        ask
    }

    /// A served question about `game`, as `ask.list` gives it.
    pub fn served(id: &str, game: Option<&str>, present: &str, choices: Value) -> Value {
        let mut ask = json!({
            "id": id, "revision": 1, "created": 1_766_390_400_000_u64, "hold": false,
            "mine": present == "window", "present": present,
            "question": {"id": "q", "title": "Sample question", "reach": "anywhere",
                         "choices": choices},
        });
        if let Some(game) = game {
            ask["game"] = json!(game);
            ask["game_title"] = json!("Sample Game");
        }
        ask
    }

    pub fn yes_no() -> Value {
        json!([{"id": "yes", "label": "Yes"},
               {"id": "no", "label": "No", "role": "safe", "default": true}])
    }

    pub fn fixture() -> Value {
        let text = include_str!("../../../../core/page/tests/fixtures/asks-served.json");
        serde_json::from_str(text).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{fixture, served, yes_no};
    use super::*;

    const EN: Language = Language::En;

    fn local(id: &str) -> Id {
        ("local".into(), id.into())
    }

    fn with(asks: Vec<Value>) -> Asks {
        let mut state = Asks::default();
        state.looked.insert("local".into());
        assert!(state.listed("local", 0, &Ok(json!({ "asks": asks })), None));
        state
    }

    #[test]
    fn the_served_fixture_reads_as_its_four_shapes() {
        let state = with(fixture()["asks"].as_array().unwrap().clone());
        assert_eq!(state.open.len(), 4);
        let toast = |n: usize| {
            let ask = state.open.iter().find(|a| a.id.1.ends_with(&n.to_string()));
            ask.unwrap().toast(None)
        };
        let labels = |n| buttons(toast(n).action.as_ref(), EN).unwrap();
        assert_eq!(labels(4), ["Deny", "Allow"], "the safe one first");
        for open in [1, 2, 3] {
            assert_eq!(labels(open), ["Open"]);
        }
        assert_eq!(toast(3).severity, Severity::Warning, "it can erase");
        assert_eq!(toast(1).message, "Sample Game: Download extra files?");
        let two = state.open.iter().find(|a| a.id.1.ends_with('2')).unwrap();
        let window = Window::new(two.clone(), EN, "Den".into());
        assert_eq!(
            window.label(&window.choices()[1]),
            "Download Proton 9 · On Den"
        );
        assert_eq!(window.initial(), Some(0));
    }

    #[test]
    fn a_toast_puts_the_safe_answer_first_whatever_the_hosts_order() {
        let state = with(vec![served("q", None, "toast", yes_no())]);
        let toast = state.open[0].toast(None);
        assert_eq!(buttons(toast.action.as_ref(), EN).unwrap(), ["No", "Yes"]);
    }

    #[test]
    fn each_question_shows_once_and_an_unknown_word_shows_as_open() {
        let mut state = with(vec![
            served("window", None, "window", yes_no()),
            served("later", None, "hologram", yes_no()),
        ]);
        let later = state.get(&local("later")).unwrap().toast(None);
        assert_eq!(buttons(later.action.as_ref(), EN).unwrap(), ["Open"]);
        let (window, toasts) = state.take_shows(false);
        assert_eq!((window, toasts), (None, vec![local("later")]));
        assert_eq!(state.take_shows(true), (Some(local("window")), vec![]));
        assert_eq!(state.take_shows(true), (None, vec![]));
    }

    #[test]
    fn a_held_question_and_one_without_a_form_wait_in_the_list() {
        let mut held = served("held", None, "toast", yes_no());
        held["hold"] = json!(true);
        let mut listed = served("listed", None, "toast", yes_no());
        listed.as_object_mut().unwrap().remove("present");
        let mut state = with(vec![held.clone(), listed.clone()]);
        assert_eq!(state.take_shows(true), (None, vec![]));
        assert_eq!(state.take_toasts().unwrap().len(), 2);
        held["hold"] = json!(false);
        state.listed("local", 0, &Ok(json!({"asks": [held, listed]})), None);
        assert_eq!(state.take_shows(true), (None, vec![local("held")]));
    }

    #[test]
    fn a_window_from_before_the_app_started_is_a_toast() {
        let mut state = Asks::default();
        let reply = Ok(json!({"asks": [served("old", None, "window", yes_no())]}));
        state.listed("local", 0, &reply, None);
        assert_eq!(state.take_shows(true), (None, vec![local("old")]));
        // A host without questions was looked at too: the next one is new.
        let mut state = Asks::default();
        state.noticed(&json!({"notifications": []}));
        assert!(state.take_reads(EN).is_empty());
        state.listed("local", 0, &reply, None);
        assert_eq!(state.take_shows(true), (Some(local("old")), vec![]));
    }

    #[test]
    fn a_question_notice_is_known_by_its_key_and_starts_one_read_at_a_time() {
        let mut state = Asks::default();
        let notices = json!({"notifications": [
            {"id": "n1", "key": "ask:a1", "resolved": false,
             "action": {"kind": "ask", "target": "a1"}},
            {"id": "n2", "key": "job:7", "resolved": false},
            {"id": "n3", "key": "ask:gone", "resolved": true},
        ]});
        state.noticed(&notices);
        let reads = state.take_reads(Language::Ar);
        assert_eq!(reads.len(), 1);
        assert_eq!(
            (reads[0].op, &reads[0].payload),
            ("ask.list", &json!({"locale": "ar"}))
        );
        state.noticed(&notices);
        assert!(state.take_reads(EN).is_empty(), "one read is out");
        let reply = Ok(json!({"asks": [served("a1", None, "toast", yes_no())]}));
        state.listed("local", 0, &reply, None);
        assert_eq!(
            state.take_toasts().unwrap()[0].host_id.as_deref(),
            Some("n1")
        );
    }

    #[test]
    fn a_paired_hosts_questions_use_its_routes() {
        let mut state = Asks::default();
        let list = state.list("den", Some(Want::Uninstalled("g".into())), EN);
        assert_eq!(list.op, "feature");
        assert_eq!(
            list.payload,
            json!({"hostId": "den", "method": "GET", "path": "/mygs/v1/asks",
                   "body": {"locale": "en"}})
        );
        let reply = Ok(json!({"asks": [served("a", Some("g"), "window", yes_no())]}));
        state.listed("den", 0, &reply, None);
        let id = ("den".to_owned(), "a".to_owned());
        assert_eq!(
            state.take_shows(true),
            (None, vec![id.clone()]),
            "never a window by itself"
        );
        let answer = state.answer(&id, "yes", None, EN).unwrap();
        assert_eq!(answer.payload["path"], "/mygs/v1/asks/a/answer");
        assert_eq!(
            answer.payload["body"],
            json!({"revision": 1, "choice": "yes", "locale": "en"})
        );
        assert_eq!(
            state.read(&id, EN).payload["path"],
            "/mygs/v1/asks/a",
            "and is read there"
        );
    }

    #[test]
    fn a_record_that_is_only_locked_names_its_host_and_is_not_listed() {
        let mut state = Asks::default();
        let reply = Ok(
            json!({"asks": [{"id": "a", "revision": 1, "game": "g", "created": 1,
            "hold": false, "mine": true, "locked": "Den"}]}),
        );
        let want = Want::Refused("g".into());
        state.listed("den", 0, &reply, Some(&want));
        assert!(state.open.is_empty());
        assert_eq!(
            state.find("den", &want, &reply),
            Found::OnHost("Den".into())
        );
        let other = Want::Refused("other".into());
        assert_eq!(state.find("den", &other, &reply), Found::Nothing);
        assert_eq!(
            state.find("den", &want, &Err(json!({"code": "not-found"}))),
            Found::Nothing,
            "an older host"
        );
    }

    #[test]
    fn an_answer_sends_the_shown_revision_and_one_at_a_time() {
        let mut ask = served("q", Some("g"), "toast", yes_no());
        ask["mine"] = json!(true);
        let mut state = with(vec![ask]);
        assert_eq!(state.answer(&local("q"), "other", None, EN), None);
        let sent = state.answer(&local("q"), "no", None, EN).unwrap();
        assert_eq!(sent.op, "ask.answer");
        assert_eq!(
            sent.payload,
            json!({"id": "q", "revision": 1, "choice": "no", "locale": "en"})
        );
        assert_eq!(state.answer(&local("q"), "yes", None, EN), None);
        // The host hides it meanwhile; a list from before the answer is read again.
        state.listed("local", 0, &Ok(json!({"asks": []})), None);
        assert!(state.get(&local("q")).is_some());
        let next = state.answered(&local("q"), Ok(json!({"done": "default", "then": "play"})));
        let play = Some("local:g".to_owned());
        assert_eq!(
            next,
            Next::Closed {
                kept: None,
                message: None,
                play
            }
        );
        let late = Ok(json!({"asks": [served("q", Some("g"), "toast", yes_no())]}));
        assert!(!state.listed("local", 0, &late, None));
        assert!(state.get(&local("q")).is_none());
    }

    #[test]
    fn ask_answered_closes_without_an_error_and_other_refusals_keep_it() {
        for code in ["ask-answered", "ask-unknown", "not-found"] {
            let mut state = with(vec![served("q", None, "toast", yes_no())]);
            state.answer(&local("q"), "no", None, EN).unwrap();
            let next = state.answered(&local("q"), Err(json!({"code": code, "message": "m"})));
            assert!(matches!(next, Next::Closed { .. }), "{code}");
            assert!(state.get(&local("q")).is_none() && !state.answering(&local("q")));
        }
        let mut state = with(vec![served("q", None, "toast", yes_no())]);
        state.take_shows(true);
        state.answer(&local("q"), "no", None, EN).unwrap();
        let next = state.answered(&local("q"), Err(json!({"code": "ask-changed"})));
        assert_eq!(next, Next::Refused("ask-changed".into()));
        assert!(
            state.answer(&local("q"), "no", None, EN).is_none(),
            "read again first"
        );
        let mut again = served("q", None, "toast", yes_no());
        again["revision"] = json!(2);
        let ask = state.reread(&local("q"), Ok(json!({ "ask": again })));
        assert_eq!(ask.unwrap().revision, 2);
        assert_eq!(
            state.take_shows(true),
            (None, vec![local("q")]),
            "shown again"
        );
        assert!(state.answer(&local("q"), "no", None, EN).is_some());
    }

    #[test]
    fn a_play_from_before_the_machine_slept_does_not_start_on_waking() {
        let pressed = 1_000_000.;
        let at = |wall| Now {
            wall,
            focused: true,
            ..Now::default()
        };
        let start = || {
            let then = game_page::Then::Launched("local:g".into());
            let (op, payload) = ("receiver.start", json!({}));
            vec![game_page::Request { then, op, payload }]
        };
        let hold = || {
            let mut state = with(vec![]);
            state.before_play("local", "g", start(), EN, pressed);
            state
        };
        // The limit's clock slept too: it ends an hour later.
        let (soon, waking) = (pressed + 6_000., pressed + 3_600_000.);
        for (wall, held) in [(soon, Held::Starts(start())), (waking, Held::Dropped)] {
            let mut state = hold();
            assert_eq!(state.take_start(&at(wall)), Held::Waits);
            state.launch_timeout(1);
            assert_eq!(state.take_start(&at(wall)), held);
            assert_eq!(state.take_start(&at(wall)), Held::Waits, "once");
        }
        // A reply that waited in the sleep opens no window either.
        let reply = Ok(json!({"ask": served("q", Some("g"), "window", yes_no())}));
        let mut state = hold();
        assert_eq!(state.launch_reply(1, &reply, waking), None);
        assert_eq!(state.take_start(&at(waking)), Held::Dropped);
        assert_eq!(state.take_shows(true), (None, vec![local("q")]));
        // A question that was on screen may wait as long as the person likes.
        let mut state = hold();
        let id = state.launch_reply(1, &reply, soon).unwrap();
        let shown = Now {
            shown: Some(&id),
            ..at(waking)
        };
        assert_eq!(state.take_start(&shown), Held::Waits);
        assert_eq!(state.take_start(&at(waking)), Held::Starts(start()));
    }

    #[test]
    fn values_are_sent_as_shown_and_a_hidden_item_is_not() {
        let mut ask = served("q", None, "window", yes_no());
        ask["question"]["items"] = json!([
            {"id": "name", "label": "Name", "kind": "text", "default": "Home", "max_len": 5},
            {"id": "size", "label": "Size", "kind": "choice", "default": "s",
             "options": [{"value": "s", "label": "Small"}, {"value": "l", "label": "Large"},
                         {"value": "x", "label": "Locked", "locked": true}]},
            {"id": "extra", "label": "Extra", "kind": "switch", "default": false,
             "visible_if": {"key": "size", "equals": "s", "not": true}},
        ]);
        let mut state = with(vec![ask]);
        let mut window = Window::new(state.open[0].clone(), EN, "Den".into());
        assert_eq!(window.items().len(), 2);
        window.write(0, "Living room");
        let sent = state
            .answer(&local("q"), "yes", Some(&window), EN)
            .unwrap()
            .payload;
        assert_eq!(sent["values"], json!({"name": "Livin", "size": "s"}));
        window.step(1, 1);
        assert_eq!(window.items().len(), 3);
        window.step(1, 1);
        assert_eq!(window.item(1).unwrap()["value"], "s", "locked is passed");
        // Read again with only a new revision, the text stays.
        let mut newer = window.ask.clone();
        newer.revision = 9;
        assert!(window.reread(newer.clone()));
        assert_eq!(window.item(0).unwrap()["value"], "Livin");
        newer.question.title = "Another".into();
        assert!(!window.reread(newer));
        assert_eq!(window.item(0).unwrap()["value"], "Home");
    }

    #[test]
    fn focus_never_opens_on_danger_or_a_locked_choice() {
        let mut choices = json!([
            {"id": "erase", "label": "Erase", "role": "danger"},
            {"id": "keep", "label": "Keep", "role": "safe", "default": true, "locked": true},
            {"id": "later", "label": "Later"},
        ]);
        let window = |choices: &Value| {
            let state = with(vec![served("q", None, "window", choices.clone())]);
            Window::new(state.open[0].clone(), EN, "Den".into())
        };
        assert_eq!(window(&choices).initial(), Some(2));
        choices[2]["locked"] = json!(true);
        assert_eq!(window(&choices).initial(), None);
        // A role this build does not know is dangerous.
        choices[2] = json!({"id": "later", "label": "Later", "role": "new"});
        assert_eq!(window(&choices).initial(), None);
    }

    #[test]
    fn every_refusal_of_an_answer_has_words_in_both_languages() {
        let known = [
            "ask-changed",
            "action-failed",
            "own-request",
            "choice-not-offered",
            "value-invalid",
            "remote-install-off",
            "remote-uninstall-off",
            "storage",
            "upload-failed",
        ];
        for language in [Language::En, Language::Ar] {
            let other = refusal(language, "a-new-code");
            assert!(!other.contains("a-new-code") && !other.starts_with("ask."));
            for code in known {
                let words = refusal(language, code);
                assert!(!words.starts_with("ask.") && words != other, "{code}");
                assert!(!words.contains(code), "{code}");
            }
        }
    }
}
