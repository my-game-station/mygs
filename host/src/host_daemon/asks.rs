//! The host's questions, as records in `<data>/asks/asks.json`. One answer closes a question:
//! `take` moves it from open to answering, its effect runs, and `finish` closes it, asks the
//! same again or asks the next. A host that stopped in between opens it again at start.
//!
//! Every call takes the file lock, reads, changes and writes. Nothing is cached: a launch
//! runs in another process. The calls block, so async code runs them through `blocking`.
use crate::operations::jobs;
use anyhow::{Context, Result, ensure};
use mygs_library::exclusive_lock::ExclusiveLock;
use mygs_page::Reach;
use mygs_page::question::{self, Fault, Question, RemoteSwitch, Switches};
use mygs_store_contract::codes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;
const FILE_MAX: usize = 16 * 1024 * 1024;
/// Open questions of one kind from one device, or from this host's owner.
const OPEN_MAX: usize = 32;
/// Closed questions are kept so a late answer hears that it was answered.
const CLOSED_MAX: usize = 50;
const CLOSED_FOR: u64 = 24 * 60 * 60 * 1000;

/// What a question is about. Never served. A new kind must raise `VERSION`: a host that does
/// not know it could read none of the questions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "about", rename_all = "snake_case")]
pub enum Subject {
    UninstallSaves {
        game: String,
    },
    RuntimeMissing {
        game: String,
        /// The raw release tag of the pin.
        tag: String,
        kind: Option<String>,
    },
    Usb {
        key: String,
    },
    Extension {
        ext: String,
        game: String,
        moment: Moment,
        /// How many questions of this chain came before.
        depth: u8,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Moment {
    AfterInstall,
    BeforeLaunch,
}

impl Subject {
    fn same(&self, other: &Subject) -> bool {
        match (self, other) {
            // The same question at another moment is not asked twice.
            (
                Subject::Extension { ext, game, .. },
                Subject::Extension {
                    ext: e, game: g, ..
                },
            ) => (ext, game) == (e, g),
            _ => self == other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum State {
    Open,
    /// The answer's effect is running.
    Answering {
        by: String,
        choice: String,
    },
    /// Without `by` and `choice` it expired, or what it was about is gone.
    Closed {
        by: Option<String>,
        choice: Option<String>,
        at: u64,
    },
}

/// Times are unix milliseconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    /// Raised by every change.
    pub revision: u32,
    pub subject: Subject,
    /// The device that caused it; `None` is this host's owner.
    pub origin: Option<String>,
    /// The origin may not answer.
    #[serde(default)]
    pub approval: bool,
    /// Nobody waits for the answer: shown as a toast, not a window.
    #[serde(default)]
    pub background: bool,
    pub game: Option<String>,
    pub game_title: Option<String>,
    pub question: Question,
    pub created: u64,
    pub expires: Option<u64>,
    pub state: State,
}

impl Record {
    fn set(&mut self, state: State) {
        self.state = state;
        self.revision += 1;
    }
    fn is_open(&self) -> bool {
        self.state == State::Open
    }
    /// Open and not over yet, swept or not.
    pub fn is_open_at(&self, now: u64) -> bool {
        self.is_open() && self.expires.is_none_or(|at| at > now)
    }
    /// Open, or being answered.
    fn waits(&self, now: u64) -> bool {
        self.is_open_at(now) || matches!(self.state, State::Answering { .. })
    }
}

/// `question` has been through `question::sanitize`.
pub struct NewRecord {
    pub subject: Subject,
    pub origin: Option<String>,
    pub approval: bool,
    pub background: bool,
    pub game: Option<String>,
    pub game_title: Option<String>,
    pub question: Question,
    pub expires: Option<u64>,
}

/// An answer whose effect the caller now runs and then `finish`es.
#[derive(Debug)]
#[must_use = "finish it, or the question stays closed to everyone until a restart"]
pub struct Taken {
    pub record: Record,
    pub values: BTreeMap<String, Value>,
}

/// What an answer's effect leaves behind.
#[derive(Clone)]
pub enum Finish {
    Done,
    /// The same question, open again.
    Again,
    Next(Box<Question>),
}

#[derive(Debug)]
pub enum AskRefusal {
    Answered,
    Changed,
    NotFound,
    /// An approval, answered by the device that asked for it.
    OwnRequest,
    ChoiceNotOffered,
    /// The owner turned off what the choice does from other devices.
    SwitchOff(&'static str),
    ValueInvalid(String),
    /// The request itself is malformed.
    Invalid,
    Limit,
    /// What the answer does failed; the question is open again.
    Failed(anyhow::Error),
    Storage(anyhow::Error),
}

impl AskRefusal {
    pub fn code(&self) -> &'static str {
        match self {
            AskRefusal::Answered => codes::ASK_ANSWERED,
            AskRefusal::Changed => codes::ASK_CHANGED,
            AskRefusal::NotFound => codes::ASK_UNKNOWN,
            AskRefusal::OwnRequest => codes::OWN_REQUEST,
            AskRefusal::ChoiceNotOffered => codes::CHOICE_NOT_OFFERED,
            AskRefusal::SwitchOff(code) => code,
            AskRefusal::Invalid => codes::INVALID_REQUEST,
            AskRefusal::ValueInvalid(_) => codes::VALUE_INVALID,
            AskRefusal::Limit => codes::ASK_LIMIT,
            AskRefusal::Failed(_) => codes::ACTION_FAILED,
            AskRefusal::Storage(_) => codes::STORAGE,
        }
    }
}

/// Why `choice` of a question as its viewer sees it is refused.
fn refused_choice(seen: &Question, choice: &str) -> AskRefusal {
    let locked = seen.choices.iter().find(|c| c.id == choice && c.locked);
    match locked.map(|c| (c.reach, c.switch)) {
        Some((Some(Reach::RemoteSwitch), Some(RemoteSwitch::Install))) => {
            AskRefusal::SwitchOff(codes::REMOTE_INSTALL_OFF)
        }
        Some((Some(Reach::RemoteSwitch), Some(RemoteSwitch::Uninstall))) => {
            AskRefusal::SwitchOff(codes::REMOTE_UNINSTALL_OFF)
        }
        _ => AskRefusal::ChoiceNotOffered,
    }
}

impl From<anyhow::Error> for AskRefusal {
    fn from(error: anyhow::Error) -> Self {
        AskRefusal::Storage(error)
    }
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    /// Oldest first.
    asks: Vec<Record>,
}

pub struct Asks {
    folder: PathBuf,
}

impl Asks {
    /// `folder` is `<data>/asks`; nothing is read or created yet.
    pub fn new(folder: &Path) -> Self {
        Self {
            folder: folder.to_path_buf(),
        }
    }

    fn path(&self) -> PathBuf {
        self.folder.join("asks.json")
    }

    fn load(&self) -> Result<(ExclusiveLock, Vec<Record>)> {
        let lock = mygs_runners::private_lock(&self.folder)?;
        let Some(value) = jobs::read_bounded(&self.path(), FILE_MAX as u64)? else {
            return Ok((lock, Vec::new()));
        };
        // Checked before the rest is read: a newer file may hold what this host cannot parse.
        ensure!(value["version"] == VERSION, "Unknown questions version");
        let mut file: File = serde_json::from_value(value).context("Invalid questions")?;
        // A host from before could keep its default further down.
        for ask in &mut file.asks {
            ask.question.default_first();
        }
        Ok((lock, file.asks))
    }

    fn save(&self, mut asks: Vec<Record>, now: u64) -> Result<()> {
        let closed_at = |r: &Record| match r.state {
            State::Closed { at, .. } => Some(at),
            _ => None,
        };
        let mut closed: Vec<u64> = asks.iter().filter_map(closed_at).collect();
        closed.sort_unstable_by(|a, b| b.cmp(a));
        let oldest = closed.get(CLOSED_MAX - 1).copied().unwrap_or(0);
        let oldest = oldest.max(now.saturating_sub(CLOSED_FOR));
        asks.retain(|r| closed_at(r).is_none_or(|at| at >= oldest));
        let bytes = serde_json::to_vec(&File {
            version: VERSION,
            asks,
        })?;
        ensure!(bytes.len() <= FILE_MAX, "Too many questions to store");
        jobs::persist_bytes(&self.path(), &bytes)
    }

    /// Changes every record `change` accepts and returns them as they are now.
    fn change(&self, now: u64, mut change: impl FnMut(&mut Record) -> bool) -> Result<Vec<Record>> {
        let (_lock, mut asks) = self.load()?;
        let changed: Vec<Record> = asks
            .iter_mut()
            .filter_map(|r| change(r).then(|| r.clone()))
            .collect();
        if !changed.is_empty() {
            self.save(asks, now)?;
        }
        Ok(changed)
    }

    /// Asks, unless the same question about the same subject is still waiting: then that one,
    /// now shown to whoever needs it next. It may be one that is being answered.
    pub fn post(&self, new: NewRecord, now: u64) -> Result<Record, AskRefusal> {
        if !new.question.safe_first() {
            return Err(anyhow::anyhow!("a question skipped `question::sanitize`").into());
        }
        let (_lock, mut asks) = self.load()?;
        let saves = matches!(new.subject, Subject::UninstallSaves { .. });
        let kind = std::mem::discriminant(&new.subject);
        let alike = asks
            .iter()
            .filter(|r| r.waits(now) && r.origin == new.origin)
            .filter(|r| std::mem::discriminant(&r.subject) == kind)
            .count();
        if let Some(same) = asks.iter_mut().find(|r| {
            // A saves question that comes back while its last answer ends is a new one.
            (r.is_open_at(now) || (!saves && r.waits(now)))
                && r.subject.same(&new.subject)
                // An extension asks one thing at a time about a game.
                && (r.question.id == new.question.id
                    || matches!(new.subject, Subject::Extension { .. }))
        }) {
            // Someone waits for it now. An approval keeps its asker, who may not answer it.
            if same.is_open() && !new.background && !same.approval {
                same.expires = new.expires;
                let shown = (new.subject, new.origin, new.background, new.question);
                let old = (
                    &same.subject,
                    &same.origin,
                    &same.background,
                    &same.question,
                );
                if old != (&shown.0, &shown.1, &shown.2, &shown.3) {
                    (same.subject, same.origin, same.background, same.question) = shown;
                    same.revision += 1;
                }
                let same = same.clone();
                self.save(asks, now)?;
                return Ok(same);
            }
            return Ok(same.clone());
        }
        // The uninstall journal keeps one saves question per game, and it must never be
        // refused: the others also leave it half of the file.
        if !saves
            && (alike >= OPEN_MAX
                || serde_json::to_vec(&asks)
                    .map_err(anyhow::Error::from)?
                    .len()
                    > FILE_MAX / 2)
        {
            return Err(AskRefusal::Limit);
        }
        let record = Record {
            id: uuid::Uuid::new_v4().to_string(),
            revision: 1,
            subject: new.subject,
            origin: new.origin,
            approval: new.approval,
            background: new.background,
            game: new.game,
            game_title: new.game_title,
            question: new.question,
            created: now,
            expires: new.expires,
            state: State::Open,
        };
        asks.push(record.clone());
        self.save(asks, now)?;
        Ok(record)
    }

    /// The open questions, newest first.
    pub fn list(&self, now: u64) -> Result<Vec<Record>> {
        let (_lock, mut asks) = self.load()?;
        asks.retain(|r| r.is_open_at(now));
        asks.reverse();
        Ok(asks)
    }

    /// Whether a question about `subject` is open or being answered.
    pub fn waits(&self, subject: &Subject, now: u64) -> Result<bool> {
        let (_lock, asks) = self.load()?;
        Ok(asks.iter().any(|r| r.waits(now) && r.subject.same(subject)))
    }

    /// An answer to a question about `subject` runs.
    pub fn answering(&self, subject: &Subject) -> Result<bool> {
        let (_lock, asks) = self.load()?;
        let runs = |r: &Record| matches!(r.state, State::Answering { .. });
        Ok(asks.iter().any(|r| runs(r) && r.subject.same(subject)))
    }

    /// One question in any state.
    pub fn get(&self, id: &str) -> Result<Option<Record>> {
        let (_lock, asks) = self.load()?;
        Ok(asks.into_iter().find(|r| r.id == id))
    }

    /// Accepts an answer. Of two at once, one is accepted. `viewer` is a paired device's
    /// switches: a choice it would see locked is refused.
    #[allow(clippy::too_many_arguments)]
    pub fn take(
        &self,
        id: &str,
        revision: u32,
        choice: &str,
        values: &BTreeMap<String, Value>,
        by: &str,
        viewer: Option<Switches>,
        now: u64,
    ) -> Result<Taken, AskRefusal> {
        let (_lock, mut asks) = self.load()?;
        let record = asks
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or(AskRefusal::NotFound)?;
        if record.approval
            && record
                .origin
                .as_deref()
                .is_some_and(|o| o.eq_ignore_ascii_case(by))
        {
            return Err(AskRefusal::OwnRequest);
        }
        if !record.is_open_at(now) {
            return Err(AskRefusal::Answered);
        }
        if record.revision != revision {
            return Err(AskRefusal::Changed);
        }
        let mut seen = record.question.clone();
        if let Some(switches) = viewer {
            question::for_remote(&mut seen, switches);
        }
        let values = question::check(&seen, choice, values).map_err(|fault| match fault {
            Fault::ChoiceNotOffered => refused_choice(&seen, choice),
            Fault::ValueInvalid(item) => AskRefusal::ValueInvalid(item),
        })?;
        record.set(State::Answering {
            by: by.to_owned(),
            choice: choice.to_owned(),
        });
        let record = record.clone();
        self.save(asks, now)?;
        Ok(Taken { record, values })
    }

    /// Ends an answer's effect. `None` when the question is not being answered.
    pub fn finish(&self, id: &str, end: Finish, now: u64) -> Result<Option<Record>> {
        let mut end = Some(end);
        let changed = self.change(now, |r| {
            let State::Answering { by, choice } = &r.state else {
                return false;
            };
            if r.id != id {
                return false;
            }
            let closed = State::Closed {
                by: Some(by.clone()),
                choice: Some(choice.clone()),
                at: now,
            };
            match end.take() {
                Some(Finish::Again) => r.set(State::Open),
                Some(Finish::Next(question)) => {
                    r.question = *question;
                    if let Subject::Extension { depth, .. } = &mut r.subject {
                        *depth = depth.saturating_add(1);
                    }
                    // The next question waits as long as the first did.
                    r.expires = r.expires.map(|at| now + at.saturating_sub(r.created));
                    r.created = now;
                    r.set(State::Open);
                }
                Some(Finish::Done) | None => r.set(closed),
            }
            true
        })?;
        Ok(changed.into_iter().next())
    }

    /// Closes the open questions whose subject is gone. `gone` runs under the file lock: it
    /// takes no other lock and reads nothing slow, so callers read the journals first.
    pub fn close_where(&self, gone: &dyn Fn(&Record) -> bool, now: u64) -> Result<Vec<Record>> {
        self.close(now, gone)
    }

    /// Closes the open questions whose time is over. Nothing was chosen, so nothing runs.
    pub fn expire(&self, now: u64) -> Result<Vec<Record>> {
        self.close(now, |r| r.expires.is_some_and(|at| at <= now))
    }

    fn close(&self, now: u64, which: impl Fn(&Record) -> bool) -> Result<Vec<Record>> {
        self.change(now, |r| {
            let close = r.is_open() && which(r);
            if close {
                r.set(State::Closed {
                    by: None,
                    choice: None,
                    at: now,
                });
            }
            close
        })
    }

    /// At host start, before anything can answer: an effect the last host did not finish is
    /// asked again.
    pub fn reopen_interrupted(&self, now: u64) -> Result<Vec<Record>> {
        self.change(now, |r| {
            let interrupted = matches!(r.state, State::Answering { .. });
            if interrupted {
                r.set(State::Open);
            }
            interrupted
        })
    }
}

#[cfg(test)]
#[path = "asks_tests.rs"]
mod tests;
