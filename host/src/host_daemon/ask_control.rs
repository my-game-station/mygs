//! Serving and answering the host's questions (`asks`).
//!
//! - Control socket (this host's owner): `ask.list {locale?}`, `ask.get {id, locale?}`,
//!   `ask.answer {id, revision, choice, values?, locale?}`, `ask.launch {game, locale?}`.
//! - API (a paired device): `GET /mygs/v1/asks`, `GET /mygs/v1/asks/<id>`,
//!   `POST /mygs/v1/asks/<id>/answer`, `POST /mygs/v1/asks/launch`, the same fields in the body.
//!
//! `ask.launch` is sent before Play of a game with `asks: true`: `{}`, or one question to show
//! first. Play goes on whatever comes back.
//!
//! A served question: `{id, revision, game?, game_title?, created, expires?, hold, mine,
//! present?, question}`. The device a host-only question came from gets `locked: "<host>"` in
//! place of the question; no other device gets it. A refusal is
//! `{"error": {"code", "category"}, "message"}`.
//!
//! An answer runs in `answer` alone: take, the subject's effect, finish. It does not stop when
//! the device that sent it goes away.
use super::asks::{AskRefusal, Finish, Moment, NewRecord, Record, State, Subject, Taken};
use super::notifications::{Action, Kind, Severity};
use super::wire::WireReply;
use super::{Shared, blocking, extension_asks, lock, remote_jobs, runtime_ask, uninstall_saves};
use crate::feature::TrustedClient;
use anyhow::Result;
use mygs_page::Reach;
use mygs_page::i18n::{self, Locale};
use mygs_page::question::{self, Question, Role, Switches};
use mygs_store_contract::{ErrorCategory, codes};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

const ROUTE: &str = "/mygs/v1/asks";
/// Notification keys and the action kind of a question.
pub(super) const KEY: &str = "ask:";
pub(super) const ACTION: &str = "ask";
/// Longer answers do not fit side by side on a toast.
const TOAST_LABEL: usize = 20;
const OWNER: &str = "owner";

pub(super) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(super) fn log(what: &str, error: &anyhow::Error) {
    let error = format!("{error:#}");
    let error = mygs_library::log::redact(&error);
    mygs_library::log::line("asks", &format!("{what}: {error}"));
}

// ---- Who sees what ----

/// Who looks at a question: this host's owner (`device` none) or a paired device.
#[derive(Clone)]
struct Viewer {
    device: Option<String>,
    switches: Switches,
    host: String,
    /// A game runs on this host: nothing shows by itself.
    hold: bool,
    locale: Locale,
}

#[derive(PartialEq)]
enum Sight {
    Hidden,
    /// Asked by this device, answered on the host.
    OnHost,
    Whole,
}

impl Viewer {
    async fn new(shared: &Arc<Shared>, client: Option<&TrustedClient>, locale: Locale) -> Self {
        let host = super::playing::host_name(shared).await;
        let device = client.map(|c| c.id.clone());
        let shared = shared.clone();
        blocking(move || {
            let run = shared.run_state();
            let on =
                |install| device.is_none() || remote_jobs::remote_off(&shared, install).is_none();
            Viewer {
                switches: Switches {
                    install: on(true),
                    uninstall: on(false),
                },
                device,
                host,
                hold: run.game.is_some() || run.pc_busy,
                locale,
            }
        })
        .await
    }

    fn sight(&self, record: &Record) -> Sight {
        sight(self.device.as_deref(), record)
    }

    fn serve(&self, record: &Record) -> Option<Value> {
        let mine = caused(self.device.as_deref(), record);
        let mut served = json!({
            "id": record.id,
            "revision": record.revision,
            "created": record.created,
            "hold": self.hold,
            "mine": mine,
        });
        for (key, value) in [("game", &record.game), ("game_title", &record.game_title)] {
            if let Some(value) = value {
                served[key] = json!(value);
            }
        }
        if let Some(expires) = record.expires {
            served["expires"] = json!(expires);
        }
        match self.sight(record) {
            Sight::Hidden => return None,
            Sight::OnHost => served["locked"] = json!(self.host),
            Sight::Whole => {
                let mut question = record.question.clone();
                question::localize(&mut question, self.locale);
                if self.device.is_some() {
                    question::for_remote(&mut question, self.switches);
                }
                if let Some(form) = present(&question, mine && !record.background) {
                    served["present"] = json!(form);
                }
                served["question"] = json!(question);
            }
        }
        Some(served)
    }
}

fn caused(device: Option<&str>, record: &Record) -> bool {
    match (device, record.origin.as_deref()) {
        (None, None) => true,
        (Some(device), Some(origin)) => device.eq_ignore_ascii_case(origin),
        _ => false,
    }
}

fn sight(device: Option<&str>, record: &Record) -> Sight {
    if device.is_none() {
        return Sight::Whole;
    }
    let own = caused(device, record);
    match (own, record.question.reach) {
        (true, _) if record.approval => Sight::Hidden,
        (true, Reach::Host) => Sight::OnHost,
        (false, Reach::Host) => Sight::Hidden,
        _ => Sight::Whole,
    }
}

/// How a served question shows by itself; `None`: it only waits in notifications.
fn present(q: &Question, waits: bool) -> Option<&'static str> {
    if q.choices.iter().all(|c| c.locked) {
        return None;
    }
    if waits {
        return Some("window");
    }
    let plain = q.items.is_empty()
        && q.choices.len() <= 2
        && q.choices
            .iter()
            .all(|c| !c.locked && c.role != Role::Danger && c.label.chars().count() <= TOAST_LABEL);
    Some(if plain { "toast" } else { "toast_open" })
}

/// The open questions `client` may read, for the notifications it is sent, and whether it
/// caused each.
pub(super) async fn readable(
    shared: &Arc<Shared>,
    client: Option<&TrustedClient>,
) -> HashMap<String, bool> {
    let (shared, device) = (shared.clone(), client.map(|c| c.id.clone()));
    blocking(move || match shared.asks.list(now()) {
        Ok(open) => open
            .into_iter()
            .filter(|r| sight(device.as_deref(), r) == Sight::Whole)
            .map(|r| (r.id.clone(), caused(device.as_deref(), &r)))
            .collect(),
        Err(error) => {
            log("questions unreadable", &error);
            HashMap::new()
        }
    })
    .await
}

// ---- Records and their notifications ----

/// The question's notification follows its state.
fn notify(shared: &Shared, record: &Record) {
    let key = format!("{KEY}{}", record.id);
    if record.state != State::Open {
        shared.notifications.resolve_key(&key);
        return;
    }
    let q = &record.question;
    let danger = q.choices.iter().any(|c| c.role == Role::Danger);
    shared.notifications.post(
        &key,
        Kind::NeedsOwner,
        if danger {
            Severity::Warning
        } else {
            Severity::Info
        },
        &q.title,
        q.body
            .as_deref()
            .or(record.game_title.as_deref())
            .unwrap_or_default(),
        Some(Action {
            kind: ACTION.into(),
            target: json!(record.id),
        }),
    );
}

/// Asks (blocking). What the subject is about must be stored before: a subject that is over,
/// such as one answered a moment ago, is not asked about again.
pub(super) fn post(shared: &Shared, new: NewRecord) -> Result<Record, AskRefusal> {
    let _sweep = lock(&shared.ask_sweep);
    post_swept(shared, new)
}

/// `post`, but not while an answer to a question about the subject runs: that answer says it.
pub(super) fn post_unless_answering(shared: &Shared, new: NewRecord) -> Result<(), AskRefusal> {
    let _sweep = lock(&shared.ask_sweep);
    if !shared.asks.answering(&new.subject)? {
        post_swept(shared, new)?;
    }
    Ok(())
}

/// `post` for who holds `ask_sweep`.
fn post_swept(shared: &Shared, new: NewRecord) -> Result<Record, AskRefusal> {
    if over(shared, &new.subject, None) {
        return Err(AskRefusal::Answered);
    }
    let before = shared.asks.list(now())?;
    let record = shared.asks.post(new, now())?;
    let same = |r: &Record| r.id == record.id && r.revision == record.revision;
    let told = shared.notifications.is_open(&format!("{KEY}{}", record.id));
    // One that says something new is told again.
    if !told || !before.iter().any(same) {
        notify(shared, &record);
    }
    Ok(record)
}

/// Whether the question `asked` (none: a new one) about `subject` is over, by what is stored now
/// (blocking). Asked under `ask_sweep`, so no question about it is posted meanwhile. What cannot
/// be read ends nothing.
fn over(shared: &Shared, subject: &Subject, asked: Option<&Record>) -> bool {
    match subject {
        Subject::Usb { key } => !shared.usb_forward.waiting().contains(key),
        Subject::UninstallSaves { game } => {
            uninstall_saves::over(shared, game, asked.map(|r| &r.question))
        }
        Subject::RuntimeMissing { game, tag, .. } => runtime_ask::over(game, tag),
        Subject::Extension { ext, game, .. } => {
            extension_asks::over(shared, ext, game, asked.map(|r| r.id.as_str()))
        }
    }
}

/// Ends the questions whose time or subject is over and brings the notifications in line
/// (blocking). A launch and a settings change may happen in another process, so this runs
/// every minute.
fn sweep(shared: &Shared) -> Result<()> {
    if let Err(error) = uninstall_saves::end_installed(shared) {
        log("uninstall journal not read", &error);
    }
    let _sweep = lock(&shared.ask_sweep);
    let now = now();
    shared.asks.expire(now)?;
    let ended: Vec<String> = shared
        .asks
        .list(now)?
        .into_iter()
        .filter(|r| over(shared, &r.subject, Some(r)))
        .map(|r| r.id)
        .collect();
    shared.asks.close_where(&|r| ended.contains(&r.id), now)?;
    uninstall_saves::settle_notices(shared);
    // The uninstall journal decides: one waiting there always has its question.
    for new in uninstall_saves::waiting(shared) {
        if !shared.asks.waits(&new.subject, now)?
            && let Err(AskRefusal::Storage(error)) = post_swept(shared, new)
        {
            return Err(error);
        }
    }
    let open = shared.asks.list(now)?;
    let keys: Vec<String> = open.iter().map(|r| format!("{KEY}{}", r.id)).collect();
    shared.notifications.resolve_stale(KEY, &keys);
    for (record, key) in open.iter().zip(&keys) {
        if !shared.notifications.is_open(key) {
            notify(shared, record);
        }
    }
    Ok(())
}

/// `sweep` right after something ended (blocking).
pub(super) fn settle(shared: &Shared) {
    if let Err(error) = sweep(shared) {
        log("questions not swept", &error);
    }
}

/// Ends the open questions `ext` has about `game`: it has nothing to ask any more (blocking).
pub(super) fn end_extension(shared: &Shared, ext: &str, game: &str) {
    let _sweep = lock(&shared.ask_sweep);
    let its = |r: &Record| matches!(&r.subject, Subject::Extension { ext: e, game: g, .. } if e == ext && g == game);
    match shared.asks.close_where(&its, now()) {
        Ok(ended) => ended.iter().for_each(|r| notify(shared, r)),
        Err(error) => log("extension questions not closed", &error),
    }
}

/// Before the sockets answer: an interrupted answer is asked again, then the sweep.
pub(super) async fn start(shared: &Arc<Shared>) {
    let first = shared.clone();
    blocking(move || {
        uninstall_saves::finish_interrupted(&first);
        let ready = first.asks.reopen_interrupted(now());
        if let Err(error) = ready.and_then(|_| sweep(&first)) {
            log("questions not read at start", &error);
        }
    })
    .await;
    let shared = Arc::downgrade(shared);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.tick().await;
        let (mut entries, mut seconds) = (None, 0);
        loop {
            tick.tick().await;
            let Some(shared) = shared.upgrade() else {
                break;
            };
            seconds += 1;
            let minute = seconds % 60 == 0;
            let mut seen: Option<uninstall_saves::Entries> = entries.take();
            entries = blocking(move || {
                // A Play that ends an uninstall's question clears it at once.
                let ended = match &mut seen {
                    Some(seen) => seen.one_ended(&shared),
                    None => {
                        seen = Some(uninstall_saves::Entries::read(&shared));
                        false
                    }
                };
                if ended || minute {
                    settle(&shared);
                }
                seen
            })
            .await;
        }
    });
}

// ---- Answers ----

struct Answer {
    id: String,
    revision: u32,
    choice: String,
    values: BTreeMap<String, Value>,
}

/// What the answer to `record` does. An error leaves the question open.
async fn effect(
    shared: &Arc<Shared>,
    record: &Record,
    choice: &str,
    values: &BTreeMap<String, Value>,
    viewer: &Viewer,
) -> Result<(Finish, Value)> {
    match &record.subject {
        Subject::Usb { key } => {
            let allow = choice == "allow";
            shared.usb_forward.decide(key, allow);
            let done = if allow { "allowed" } else { "denied" };
            mygs_library::log::line("host", &format!("usb forward {done}"));
            Ok((Finish::Done, json!({"done": done})))
        }
        Subject::UninstallSaves { game } => {
            uninstall_saves::look_again(shared, game).await?;
            let host = super::playing::host_name(shared).await;
            let (shared, game, choice) = (shared.clone(), game.clone(), choice.to_owned());
            blocking(move || uninstall_saves::effect(&shared, &game, &choice, &host)).await
        }
        Subject::RuntimeMissing { game, tag, kind } => {
            runtime_ask::effect(shared, (game, tag, kind.as_deref()), choice).await
        }
        Subject::Extension { .. } => {
            let given = extension_asks::Given {
                choice,
                values,
                device: viewer.device.as_deref(),
                locale: tag(viewer.locale),
            };
            extension_asks::effect(shared, record, given).await
        }
    }
}

/// Takes the answer, runs its effect and ends the question, on a task of its own: a device
/// that disconnects never leaves a question half answered.
async fn answer(shared: &Arc<Shared>, answer: Answer, viewer: Viewer) -> Result<Value, AskRefusal> {
    let shared = shared.clone();
    tokio::spawn(async move {
        let taken = {
            let shared = shared.clone();
            let device = viewer.device.clone();
            let switches = device.is_some().then_some(viewer.switches);
            blocking(move || take(&shared, &answer, device.as_deref(), switches)).await?
        };
        let Taken { record, values } = taken;
        let State::Answering { choice, .. } = record.state.clone() else {
            return Err(AskRefusal::Answered);
        };
        let ended = tokio::spawn({
            let (shared, record, viewer) = (shared.clone(), record.clone(), viewer.clone());
            async move { effect(&shared, &record, &choice, &values, &viewer).await }
        })
        .await
        .unwrap_or_else(|panic| Err(panic.into()));
        let (end, reply) = match ended {
            Ok((end, reply)) => (end, Ok(reply)),
            Err(error) => (Finish::Again, Err(AskRefusal::Failed(error))),
        };
        let next = matches!(end, Finish::Next(_));
        let after = {
            let (shared, id) = (shared.clone(), record.id.clone());
            blocking(move || finish(&shared, &id, end)).await
        };
        let mut reply = reply?;
        // A path is the owner's only.
        if viewer.device.is_some()
            && let Some(reply) = reply.as_object_mut()
        {
            reply.remove("kept");
        }
        if next && let Some(next) = after.and_then(|r| viewer.serve(&r)) {
            reply["next"] = next;
        }
        Ok(reply)
    })
    .await
    .unwrap_or_else(|panic| Err(AskRefusal::Storage(panic.into())))
}

fn take(
    shared: &Shared,
    answer: &Answer,
    device: Option<&str>,
    switches: Option<Switches>,
) -> Result<Taken, AskRefusal> {
    let _sweep = lock(&shared.ask_sweep);
    let record = shared.asks.get(&answer.id)?.ok_or(AskRefusal::NotFound)?;
    // Only who reads the whole question may answer it.
    match sight(device, &record) {
        Sight::Whole => {}
        Sight::OnHost => return Err(AskRefusal::ChoiceNotOffered),
        Sight::Hidden if caused(device, &record) => return Err(AskRefusal::OwnRequest),
        Sight::Hidden => return Err(AskRefusal::NotFound),
    }
    if over(shared, &record.subject, Some(&record)) {
        let ended = shared.asks.close_where(&|r| r.id == record.id, now())?;
        ended.iter().for_each(|r| notify(shared, r));
    }
    shared.asks.take(
        &answer.id,
        answer.revision,
        &answer.choice,
        &answer.values,
        device.unwrap_or(OWNER),
        switches,
        now(),
    )
}

/// Tried again: a question left answering is hidden from everyone until the host restarts.
fn finish(shared: &Shared, id: &str, end: Finish) -> Option<Record> {
    let _sweep = lock(&shared.ask_sweep);
    for attempt in 1..=3 {
        match shared.asks.finish(id, end.clone(), now()) {
            Ok(record) => {
                if let Some(record) = &record {
                    notify(shared, record);
                }
                return record;
            }
            Err(error) => log(&format!("answer not stored, try {attempt}"), &error),
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    None
}

// ---- The two sockets ----

/// `ask-unknown` is 410, never 404: 404 and an untyped 400 are how a host without questions
/// answers.
fn refusal(refused: AskRefusal) -> (u16, Value) {
    let code = refused.code();
    if let AskRefusal::Storage(error) | AskRefusal::Failed(error) = &refused {
        log("question refused", error);
    }
    let (status, message) = match code {
        codes::ASK_ANSWERED => (409, "This question was answered already"),
        codes::ASK_CHANGED => (409, "This question changed"),
        codes::ASK_LIMIT => (409, "Too many questions are waiting"),
        codes::ASK_UNKNOWN => (410, "This question is gone"),
        codes::OWN_REQUEST => (403, "Another device has to allow this"),
        codes::REMOTE_INSTALL_OFF => (403, "Installing from other devices is off on this host"),
        codes::REMOTE_UNINSTALL_OFF => {
            (403, "Removing games from other devices is off on this host")
        }
        codes::CHOICE_NOT_OFFERED => (409, "Choose one of the offered answers"),
        codes::VALUE_INVALID => (409, "A value does not fit"),
        codes::ACTION_FAILED => (409, "The host could not do that"),
        codes::INVALID_REQUEST => (400, "The request is not valid"),
        _ => (500, "The host could not save the answer"),
    };
    let category = codes::category(code).unwrap_or(ErrorCategory::Internal);
    let error = json!({"code": code, "category": category, "message": message});
    (status, json!({"error": error, "message": message}))
}

fn locale(request: &Map<String, Value>) -> Result<Locale, AskRefusal> {
    match request.get("locale") {
        None | Some(Value::Null) => Ok(Locale::English),
        Some(Value::String(tag)) if tag.len() <= 35 => Ok(i18n::locale(Some(tag))),
        Some(_) => Err(AskRefusal::Invalid),
    }
}

fn tag(locale: Locale) -> &'static str {
    match locale {
        Locale::English => "en",
        Locale::Arabic => "ar",
    }
}

/// Before Play: the question of the game's extension, asked of whoever pressed it. The whole
/// takes at most `PATIENCE`, the start of the adapter included.
async fn launch(
    shared: &Arc<Shared>,
    request: &Map<String, Value>,
    viewer: Viewer,
) -> Result<Value, AskRefusal> {
    let game = request.get("game").and_then(Value::as_str);
    let game = game.filter(|g| g.len() == 64 && g.bytes().all(|b| b.is_ascii_hexdigit()));
    let game = game.ok_or(AskRefusal::Invalid)?;
    let (device, locale) = (viewer.device.clone(), tag(viewer.locale));
    let asked = extension_asks::describe(shared, game, Moment::BeforeLaunch, device, locale);
    let asked = tokio::time::timeout(extension_asks::PATIENCE, asked).await;
    // The launch moment is the one exception to showing nothing during play.
    let viewer = Viewer {
        hold: false,
        ..viewer
    };
    let shown = asked.ok().flatten().and_then(|r| viewer.serve(&r));
    Ok(shown.map_or_else(|| json!({}), |ask| json!({ "ask": ask })))
}

async fn list(shared: &Arc<Shared>, viewer: Viewer) -> Result<Value, AskRefusal> {
    let shared = shared.clone();
    let open = blocking(move || shared.asks.list(now())).await?;
    let asks: Vec<Value> = open.iter().filter_map(|r| viewer.serve(r)).collect();
    Ok(json!({ "asks": asks }))
}

async fn get(shared: &Arc<Shared>, id: &str, viewer: Viewer) -> Result<Value, AskRefusal> {
    let (shared, id) = (shared.clone(), id.to_owned());
    let record = blocking(move || shared.asks.get(&id)).await?;
    let served = record.as_ref().and_then(|r| viewer.serve(r));
    match (record, served) {
        (Some(record), Some(served)) if record.is_open_at(now()) => Ok(json!({ "ask": served })),
        (Some(_), Some(_)) => Err(AskRefusal::Answered),
        _ => Err(AskRefusal::NotFound),
    }
}

async fn answer_request(
    shared: &Arc<Shared>,
    id: &str,
    request: &Map<String, Value>,
    viewer: Viewer,
) -> Result<Value, AskRefusal> {
    let values = match request.get("values") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Object(values)) => values.clone().into_iter().collect(),
        Some(_) => return Err(AskRefusal::Invalid),
    };
    let revision = request.get("revision").and_then(Value::as_u64);
    let revision = revision.and_then(|r| u32::try_from(r).ok());
    let choice = request.get("choice").and_then(Value::as_str);
    let (Some(revision), Some(choice)) = (revision, choice) else {
        return Err(AskRefusal::Invalid);
    };
    let given = Answer {
        id: id.into(),
        revision,
        choice: choice.into(),
        values,
    };
    answer(shared, given, viewer).await
}

/// The `ask.*` control ops: this host's owner.
pub(super) async fn handle(
    shared: &Arc<Shared>,
    kind: &str,
    request: &Map<String, Value>,
) -> Value {
    let id = request.get("id").and_then(Value::as_str);
    let result = async {
        let viewer = Viewer::new(shared, None, locale(request)?).await;
        match (kind, id) {
            ("ask.list", _) => list(shared, viewer).await,
            ("ask.launch", _) => launch(shared, request, viewer).await,
            ("ask.get", Some(id)) => get(shared, id, viewer).await,
            ("ask.answer", Some(id)) => answer_request(shared, id, request, viewer).await,
            _ => Err(AskRefusal::Invalid),
        }
    };
    let (ok, mut reply) = match result.await {
        Ok(reply) => (true, reply),
        Err(refused) => (false, refusal(refused).1),
    };
    reply["ok"] = json!(ok);
    reply
}

/// The `/mygs/v1/asks` routes of a paired device; `None` for another path.
pub(super) async fn api(
    shared: &Arc<Shared>,
    method: &str,
    path: &str,
    client: Option<&TrustedClient>,
    body: Option<&Value>,
) -> Option<WireReply> {
    let rest = path.strip_prefix(ROUTE)?;
    let parts: Vec<&str> = match rest {
        "" => vec![],
        rest => rest.strip_prefix('/')?.split('/').collect(),
    };
    let Some(client) = client else {
        return Some(WireReply::error(403, "not-paired"));
    };
    if !super::controllers::paired(shared, Some(client)).await {
        return Some(WireReply::error(403, "not-paired"));
    }
    if body.is_some_and(|b| b.to_string().len() > super::api::MAX_BODY) {
        return Some(WireReply::error(413, "body-too-large"));
    }
    let empty = Map::new();
    let result = async {
        let request = match body {
            None => &empty,
            Some(Value::Object(request)) => request,
            Some(_) => return Err(AskRefusal::Invalid),
        };
        let viewer = Viewer::new(shared, Some(client), locale(request)?).await;
        match (method, parts.as_slice()) {
            ("GET", []) => list(shared, viewer).await,
            ("GET", [id]) => get(shared, id, viewer).await,
            ("POST", ["launch"]) => launch(shared, request, viewer).await,
            ("POST", [id, "answer"]) => answer_request(shared, id, request, viewer).await,
            _ => Err(AskRefusal::Invalid),
        }
    };
    Some(match result.await {
        Ok(reply) => WireReply::json(200, &reply),
        Err(refused) => {
            let (status, reply) = refusal(refused);
            WireReply::json(status, &reply)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_refusal_has_its_own_status_and_category() {
        for (refused, status) in [
            (AskRefusal::Answered, 409),
            (AskRefusal::Changed, 409),
            (AskRefusal::NotFound, 410),
            (AskRefusal::OwnRequest, 403),
            (AskRefusal::SwitchOff(codes::REMOTE_INSTALL_OFF), 403),
            (AskRefusal::SwitchOff(codes::REMOTE_UNINSTALL_OFF), 403),
            (AskRefusal::ChoiceNotOffered, 409),
            (AskRefusal::ValueInvalid("n".into()), 409),
            (AskRefusal::Limit, 409),
            (AskRefusal::Invalid, 400),
            (AskRefusal::Failed(anyhow::anyhow!("/home/x")), 409),
            (AskRefusal::Storage(anyhow::anyhow!("/home/x")), 500),
        ] {
            let code = refused.code();
            let (got, reply) = refusal(refused);
            assert_eq!((got, &reply["error"]["code"]), (status, &json!(code)));
            let category = codes::category(code).unwrap();
            assert_eq!(reply["error"]["category"], json!(category));
            assert!(!reply.to_string().contains("/home"), "{code}");
        }
    }
}
