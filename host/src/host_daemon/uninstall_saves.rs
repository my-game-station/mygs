//! The saves question of an uninstall. The store removes the game; MyGS then removes
//! the game's own Windows environment, except its saves when they are not in the game's cloud:
//!
//! - Saves in the cloud (or no saves): the whole environment goes when the store's job ends.
//! - Not yet uploaded: "Latest progress is not uploaded", Upload first or Delete saves.
//!   Saves go only once the store says the cloud has them; a store that does not track the game
//!   after all leads to the next question.
//! - No cloud for this game: "Remove saves too?", Yes removes them, No keeps them in
//!   `<data>/kept-saves/<game>/` and the next install's first Play puts them back.
//!
//! Deleting the saves also deletes the stored copies of the game's Windows setup, when the
//! question said so.
//!
//! Everything but the saves goes when the store's job ends; the answer may come before or
//! after. `<data>/uninstall-saves/journal.json` decides what is still open; the question itself is a
//! host record (`asks`), so a closed window or a host restart keeps it.
//!
//! The choice is `upload` or `delete` (not uploaded), `delete` or `keep` (no cloud). A device
//! hears "Saves kept on <host>", never the path.
use super::asks::{AskRefusal, Finish, NewRecord, Subject};
use super::notifications::{Kind, Severity};
use super::{Shared, blocking};
use crate::operations::jobs;
use anyhow::{Context, Result, bail, ensure};
use mygs_downloads::{JobKind, JobPhase, JobRecord};
use mygs_page::question;
use mygs_runners::{EnvironmentStore, SavesRefused};
use mygs_store_contract::{CloudChoice, CloudRequest, CloudState, ErrorCategory, Store};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

const VERSION: u32 = 1;
/// Held from before an uninstall's job is queued until its entry is written.
pub(super) static BEGIN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// The journal, in its own folder beside the `.lock` every writer holds.
pub(crate) const JOURNAL: &str = "uninstall-saves/journal.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Question {
    NotUploaded,
    NoCloud,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Upload,
    Delete,
    Keep,
}

impl Question {
    fn allows(self, choice: Choice) -> bool {
        matches!(
            (self, choice),
            (Question::NotUploaded, Choice::Upload | Choice::Delete)
                | (Question::NoCloud, Choice::Delete | Choice::Keep)
        )
    }
    fn title(self) -> &'static str {
        match self {
            Question::NotUploaded => "Latest progress is not uploaded",
            Question::NoCloud => "Remove saves too?",
        }
    }
}

/// Why the host could not remove a game's Windows setup, or keep its saves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    InUse,
    LinkedFolder,
    Unreadable,
    #[serde(other)]
    Other,
}

impl Refusal {
    fn of(error: &anyhow::Error) -> Self {
        match error.downcast_ref::<SavesRefused>() {
            Some(SavesRefused::InUse) => Refusal::InUse,
            Some(SavesRefused::LinkedFolder) => Refusal::LinkedFolder,
            Some(SavesRefused::Unreadable) => Refusal::Unreadable,
            None => Refusal::Other,
        }
    }
    /// The reason in English and Arabic.
    fn words(self) -> [&'static str; 2] {
        match self {
            Refusal::InUse => ["It is still in use.", "لا يزال قيد الاستخدام."],
            Refusal::LinkedFolder => [
                "One of its folders is a link to another place.",
                "أحد مجلداته رابط إلى مكان آخر.",
            ],
            Refusal::Unreadable => [
                "One of its files or folders cannot be read or removed.",
                "تتعذر قراءة أحد ملفاته أو مجلداته أو إزالته.",
            ],
            Refusal::Other => ["The host's log says why.", "السبب في سجل الجهاز المضيف."],
        }
    }
    /// What the question says while it stays open. A question's body has at most 240
    /// characters, or the whole question is refused: `longest` cuts the title.
    fn lines(self, title: &str, longest: usize) -> [String; 2] {
        let title = title.chars().filter(|c| !c.is_control());
        let title: String = title.take(longest).collect();
        let [english, arabic] = self.words();
        [
            format!("The Windows setup of {title} was not removed. {english} Answer to try again."),
            format!("لم تتم إزالة تجهيز Windows للعبة {title}. {arabic} أجب للمحاولة مجددًا."),
        ]
    }
}

/// One uninstall whose environment is not removed yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub title: String,
    pub store: String,
    /// The store's own game id.
    pub game: String,
    pub job: String,
    pub environment: String,
    pub question: Option<Question>,
    #[serde(default)]
    pub choice: Option<Choice>,
    /// The store's job finished: only the saves are left.
    #[serde(default)]
    pub removed: bool,
    /// The store's job finished, also when the removal that follows was refused: an answer
    /// tries it again and waits for nothing.
    #[serde(default)]
    pub ended: bool,
    /// The paired device that started the uninstall; `None` for this host's owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// The progress was uploaded; `question` is about the other files.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uploaded: bool,
    /// The store's job is over, and the host could not do its part: the next answer, or the
    /// next host start without a question, tries again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<Refusal>,
    /// How the store's job ended is not known (`job_lost`): the game may still be installed, so
    /// only an answer moves this on, and the library is read again before it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lost: bool,
    /// The setup has stored copies: the question says that they go with the saves.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub copies: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Journal {
    version: u32,
    games: BTreeMap<String, Pending>,
    /// Unfinished jobs whose entry a Play or an install ended, until they end.
    // shortcut: a host that dies as such a job ends leaves its id here, which matches nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    back: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Done {
    /// The store's job has not finished; the answer waits for it.
    Waiting,
    /// The question is open.
    Asked(Question),
    Removed,
    Kept(PathBuf),
    UploadFailed,
    /// Everything else is gone and the upload is next; the lock is free meanwhile.
    Uploading,
    /// Nothing more was removed; the question, if there is one, is open.
    Refused(Refusal),
    /// The store's job failed or was cancelled, or another game uses the environment: it stays.
    Abandoned,
}

/// The journal and the environments it removes. Paths come in, so tests stay hermetic.
pub struct Uninstalls {
    pub journal: PathBuf,
    pub environments: EnvironmentStore,
    /// The compatibility settings root (`compatibility-games.json`).
    pub settings: PathBuf,
    /// The games this host's owner added; each names its environment itself.
    pub local_games: PathBuf,
}

impl Uninstalls {
    /// Held across every read, change and write of the journal, and across the removal an
    /// answer decides, never across an upload: the daemon and a launch run in different
    /// processes.
    fn lock(&self) -> Result<mygs_library::exclusive_lock::ExclusiveLock> {
        mygs_runners::private_lock(self.journal.parent().context("Invalid uninstall journal")?)
    }

    fn load(&self) -> Result<Journal> {
        let journal: Journal = match jobs::read_bounded(&self.journal, 1 << 20)? {
            Some(value) => serde_json::from_value(value)?,
            None => {
                return Ok(Journal {
                    version: VERSION,
                    ..Default::default()
                });
            }
        };
        ensure!(
            journal.version == VERSION,
            "Unknown uninstall journal version"
        );
        Ok(journal)
    }
    fn save(&self, journal: &Journal) -> Result<()> {
        jobs::persist(&self.journal, journal)
    }

    /// Read without the lock, which a removal holds: every write replaces the file whole.
    pub fn pending(&self) -> Result<BTreeMap<String, Pending>> {
        Ok(self.load()?.games)
    }

    /// A Play or an install ended the entry of the unfinished job `job`.
    pub fn back(&self, job: &str) -> Result<bool> {
        Ok(self.load()?.back.iter().any(|back| back == job))
    }

    /// The game's own environment, when the uninstall has one to remove.
    pub fn own_environment(&self, game: &str) -> Option<String> {
        let id = mygs_runners::game_settings(&self.settings, game)
            .ok()?
            .environment_id?;
        self.environments.own_prefix(&id).ok()??;
        // A list that cannot be read may name it: the prefix stays.
        (!self.another_games(game, &id).ok()?).then_some(id)
    }

    /// Another game, also one the owner added, names the environment: it is not `game`'s alone.
    fn another_games(&self, game: &str, environment: &str) -> Result<bool> {
        let names = |id: &Option<String>| id.as_deref() == Some(environment);
        let store = mygs_runners::all_game_settings(&self.settings)?
            .iter()
            .any(|(other, s)| other != game && names(&s.environment_id));
        let local = mygs_library::local::load(&self.local_games)?
            .iter()
            .any(|g| names(&g.environment_id));
        Ok(store || local)
    }

    pub fn has_saves(&self, environment: &str) -> bool {
        self.environments.has_saves(environment).unwrap_or(false)
    }

    /// The question an uninstall needs; `cloud` asks the store of the game's cloud progress.
    fn question(
        &self,
        environment: &str,
        cloud: impl FnOnce() -> Result<CloudState, mygs_store_contract::StoreError>,
    ) -> Option<Question> {
        // Saves outside the user folders, or moved by a stopped reset, are in no cloud the store
        // can answer for.
        if self
            .environments
            .has_saves_apart(environment)
            .unwrap_or(true)
        {
            return Some(Question::NoCloud);
        }
        self.has_saves(environment)
            .then(|| question_for(cloud()))
            .flatten()
    }

    pub fn begin(&self, game: &str, pending: Pending) -> Result<()> {
        let _lock = self.lock()?;
        let mut journal = self.load()?;
        journal.games.insert(game.into(), pending);
        self.save(&journal)
    }

    /// The store's job `job` ended. Answers the game it belonged to and what happened.
    pub fn job_ended(
        &self,
        job: &str,
        completed: bool,
        upload: &dyn Fn(&mut Pending) -> Option<Question>,
    ) -> Result<Option<(String, Pending, Done)>> {
        let lock = self.lock()?;
        let mut journal = self.load()?;
        let Some((game, mut pending)) = journal
            .games
            .iter()
            .find(|(_, p)| p.job == job && !p.removed)
            .map(|(g, p)| (g.clone(), p.clone()))
        else {
            if journal.back.iter().any(|back| back == job) {
                journal.back.retain(|back| back != job);
                self.save(&journal)?;
            }
            return Ok(None);
        };
        if !completed {
            journal.games.remove(&game);
            self.save(&journal)?;
            return Ok(Some((game, pending, Done::Abandoned)));
        }
        let done = self.carry_out(&mut journal, &game, &mut pending, None);
        self.save(&journal)?;
        if done == Done::Uploading {
            drop(lock);
            let done = self.upload_and_carry_out(&game, pending, upload)?;
            return Ok(done.map(|(pending, done)| (game, pending, done)));
        }
        Ok(Some((game, pending, done)))
    }

    /// The upload an entry waits for, without the lock, then the rest. `None` when a Play or an
    /// install ended the entry meanwhile: nothing is removed.
    fn upload_and_carry_out(
        &self,
        game: &str,
        waits: Pending,
        upload: &dyn Fn(&mut Pending) -> Option<Question>,
    ) -> Result<Option<(Pending, Done)>> {
        let mut pending = waits.clone();
        let left = upload(&mut pending);
        let _lock = self.lock()?;
        let mut journal = self.load()?;
        if journal.games.get(game) != Some(&waits) {
            return Ok(None);
        }
        let done = self.carry_out(&mut journal, game, &mut pending, Some(left));
        self.save(&journal)?;
        Ok(Some((pending, done)))
    }

    /// An upload before the store's job left `left` to ask; `uploaded`: the progress is in the
    /// cloud and only other files are left. Answers the entry when its question changed. An
    /// answer the player gave meanwhile stays.
    pub fn uploaded_before(
        &self,
        job: &str,
        left: Option<Question>,
        uploaded: bool,
    ) -> Result<Option<(String, Pending)>> {
        if left == Some(Question::NotUploaded) {
            return Ok(None);
        }
        let _lock = self.lock()?;
        let mut journal = self.load()?;
        let Some((game, pending)) = journal
            .games
            .iter_mut()
            .find(|(_, p)| p.job == job && !p.ended && p.question == Some(Question::NotUploaded))
        else {
            return Ok(None);
        };
        // With an answer, the job's end does what it says; "Upload first" then finds the
        // progress uploaded.
        if left.is_none() || pending.choice.is_none() {
            pending.question = left;
        }
        pending.uploaded = uploaded;
        let changed = (game.clone(), pending.clone());
        self.save(&journal)?;
        Ok(Some(changed))
    }

    /// The list of jobs forgot `job`, and its game does not look installed. How it ended is not
    /// known and that look may be wrong, so nothing is removed before the player answers: an
    /// earlier answer no longer counts. Without saves there is nothing to ask, and it all stays.
    fn job_lost(&self, job: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut journal = self.load()?;
        journal.games.retain(|_, entry| {
            if entry.job != job || entry.removed {
                return true;
            }
            // Not `ended`: a host from before `lost` would remove the setup without an answer.
            entry.lost = true;
            entry.choice = None;
            let apart = || self.environments.has_saves_apart(&entry.environment);
            if entry.question.is_none()
                && (self.has_saves(&entry.environment) || apart().unwrap_or(true))
            {
                entry.question = Some(Question::NoCloud);
            }
            entry.question.is_some()
        });
        self.save(&journal)
    }

    /// The game is installed or played again while its question is open: nothing more is
    /// removed, and what is left of its prefix (the saves) becomes the new install's.
    /// Answers the library ids whose question ended. A game without an entry never waits for
    /// another game's removal or upload.
    pub fn supersede(&self, matches: &dyn Fn(&str, &Pending) -> bool) -> Result<Vec<String>> {
        if !self.pending()?.iter().any(|(game, p)| matches(game, p)) {
            return Ok(Vec::new());
        }
        let _lock = self.lock()?;
        let mut journal = self.load()?;
        let ended: Vec<String> = journal
            .games
            .iter()
            .filter(|(game, pending)| matches(game, pending))
            .map(|(game, _)| game.clone())
            .collect();
        if !ended.is_empty() {
            let running = journal
                .games
                .iter()
                .filter(|(game, p)| ended.contains(game) && !p.ended && !p.removed && !p.lost);
            journal.back.extend(running.map(|(_, p)| p.job.clone()));
            journal.games.retain(|game, _| !ended.contains(game));
            self.save(&journal)?;
        }
        Ok(ended)
    }

    /// The owner's answer to the game's question. `None` when the question has ended (the
    /// game was installed or played again): the answer does nothing.
    pub fn answer(
        &self,
        game: &str,
        choice: Choice,
        upload: &dyn Fn(&mut Pending) -> Option<Question>,
    ) -> Result<Option<(Pending, Done)>> {
        let lock = self.lock()?;
        let mut journal = self.load()?;
        let Some(mut pending) = journal.games.get(game).cloned() else {
            return Ok(None);
        };
        // The upload before the removal ended while the player answered the question it changed.
        let raced = !pending.ended && !pending.lost && Question::NotUploaded.allows(choice);
        match pending.question {
            Some(question) if question.allows(choice) => {}
            // All of it is in the cloud, and everything goes with the job.
            None if raced => {}
            // It is uploaded; other files are left to ask about.
            Some(Question::NoCloud) if raced && pending.uploaded => {
                return Ok(Some((pending, Done::UploadFailed)));
            }
            Some(_) => bail!("Choose one of the offered answers"),
            None => bail!("This uninstall has no open question"),
        }
        pending.choice = Some(choice);
        let done = if pending.removed || pending.ended || pending.lost {
            self.carry_out(&mut journal, game, &mut pending, None)
        } else {
            journal.games.insert(game.into(), pending.clone());
            Done::Waiting
        };
        self.save(&journal)?;
        if done == Done::Uploading {
            drop(lock);
            return self.upload_and_carry_out(game, pending, upload);
        }
        Ok(Some((pending, done)))
    }

    /// Does the host's part once the store's job is over. An entry stays while something is
    /// left to ask or to try again. `uploaded`: what the upload it asked for left to ask.
    fn carry_out(
        &self,
        journal: &mut Journal,
        game: &str,
        pending: &mut Pending,
        uploaded: Option<Option<Question>>,
    ) -> Done {
        let done = self
            .try_out(game, pending, uploaded)
            .unwrap_or_else(|error| {
                log("uninstall refused", &error);
                Done::Refused(Refusal::of(&error))
            });
        if done == Done::Removed && pending.choice == Some(Choice::Delete) && pending.copies {
            self.delete_copies(&pending.environment);
        }
        pending.refused = match done {
            Done::Refused(why) => Some(why),
            _ => None,
        };
        if matches!(done, Done::Removed | Done::Kept(_) | Done::Abandoned) {
            journal.games.remove(game);
        } else {
            // An upload on its way keeps the answer it belongs to.
            if done != Done::Uploading {
                pending.choice = None;
            }
            journal.games.insert(game.into(), pending.clone());
        }
        done
    }

    /// The stored copies of a setup that is gone. One that cannot go stays on the list in
    /// Settings, Downloads.
    fn delete_copies(&self, environment: &str) {
        let store = &self.environments;
        let copies = store.copies_of(environment).unwrap_or_else(|error| {
            log("setup copies not read", &error);
            vec![]
        });
        let retired = copies.iter().filter_map(|copy| {
            let retired = store.retire_removed_copy(environment, copy);
            retired
                .inspect_err(|error| log("setup copy not deleted", error))
                .ok()
        });
        super::setup_copies::delete_retired(store, retired.collect());
    }

    fn try_out(
        &self,
        game: &str,
        pending: &mut Pending,
        uploaded: Option<Option<Question>>,
    ) -> Result<Done> {
        let environment = pending.environment.clone();
        let again = std::mem::replace(&mut pending.ended, true);
        // It may have become another game's since the uninstall began: that game keeps it all.
        if self.another_games(game, &environment)? {
            return Ok(Done::Abandoned);
        }
        let half = self.environments.half_removed(&environment);
        if half || self.gone(&environment) {
            pending.removed = true;
            // A host stopped after the removal and before the journal, or a part of the files
            // is left, perhaps after another answer than this one: what is left is not lost
            // before the player says so again.
            match (pending.choice, pending.question) {
                (Some(Choice::Keep), _) => {
                    if half {
                        self.environments.keep_saves(&environment, game)?;
                    }
                    self.remove(game, &environment)?;
                    // An earlier Keep may have moved the saves.
                    let kept = self.environments.kept_saves(game)?;
                    return Ok(if kept.is_dir() {
                        Done::Kept(kept)
                    } else {
                        Done::Removed
                    });
                }
                // Part of the saves is no progress to upload.
                (Some(Choice::Upload), _) if half => {
                    pending.question = Some(Question::NoCloud);
                    return Ok(Done::UploadFailed);
                }
                (None, Some(question)) if half => return Ok(Done::Asked(question)),
                _ => {
                    self.remove(game, &environment)?;
                    return Ok(Done::Removed);
                }
            }
        }
        // Tried again later, the store's word that the cloud has everything is old. And no store
        // answers for saves outside the user folders, which may be newer than the uninstall, or
        // than the host that began it.
        if pending.question.is_none() {
            let apart = || self.environments.has_saves_apart(&environment);
            if (again && self.has_saves(&environment)) || apart().unwrap_or(true) {
                pending.question = Some(Question::NoCloud);
            }
        }
        let Some(question) = pending.question else {
            self.remove(game, &environment)?;
            return Ok(Done::Removed);
        };
        // Also before an upload: it refuses when a save folder cannot be read, and a store must
        // never take that for deleted progress.
        self.environments.remove_all_but_saves(&environment)?;
        pending.removed = true;
        let Some(choice) = pending.choice else {
            return Ok(Done::Asked(question));
        };
        if choice == Choice::Upload {
            // Empty folders are never uploaded: a store could take them for deleted progress.
            let left = match (self.environments.has_user_files(&environment)?, uploaded) {
                (false, _) => None,
                (true, None) => return Ok(Done::Uploading),
                // The game is gone, so no later try can upload: the player may keep the saves.
                (true, Some(left)) => left.map(|_| Question::NoCloud),
            };
            // No store answers for saves outside the user folders.
            let apart = self.environments.has_saves_apart(&environment);
            let left = left.or(apart.unwrap_or(true).then_some(Question::NoCloud));
            if let Some(left) = left {
                pending.question = Some(left);
                return Ok(Done::UploadFailed);
            }
        }
        let done = match choice {
            Choice::Upload | Choice::Delete => Done::Removed,
            Choice::Keep => Done::Kept(self.environments.keep_saves(&environment, game)?),
        };
        self.remove(game, &environment)?;
        Ok(done)
    }

    /// The environment's record is gone: it was removed before.
    fn gone(&self, environment: &str) -> bool {
        self.environments.record(environment).is_err_and(|error| {
            error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        })
    }

    /// Ends the entries whose environment went and whose journal write did not happen.
    /// One with saves left by a removal that stopped half way waits for its answer.
    pub fn finish_interrupted(&self) -> Result<()> {
        let _lock = self.lock()?;
        let mut journal = self.load()?;
        let mut finished = false;
        // A host that stopped during an upload an answer asked for: it is asked again.
        for pending in journal.games.values_mut().filter(|p| p.ended) {
            finished |= pending.choice.take().is_some();
        }
        for pending in journal.games.values() {
            let dropped = (self.environments).drop_half_removed_record(&pending.environment);
            if let Err(error) = dropped {
                log("record of a removed setup not removed", &error);
            }
        }
        let gone: Vec<(String, String, bool)> = journal
            .games
            .iter()
            .filter(|(_, p)| self.gone(&p.environment))
            .map(|(game, p)| {
                let waits = p.open().is_some() && self.environments.half_removed(&p.environment);
                (game.clone(), p.environment.clone(), waits)
            })
            .collect();
        for (game, environment, waits) in gone {
            if waits {
                self.forget(&game, &environment)?;
                continue;
            }
            match self.remove(&game, &environment) {
                Ok(()) => {
                    journal.games.remove(&game);
                    finished = true;
                }
                // The rest of its files stays for the next answer or start.
                Err(error) => log("rest of a removed setup not removed", &error),
            }
        }
        if finished {
            self.save(&journal)?;
        }
        Ok(())
    }

    /// The environment and the game's link to it: the next Play makes a new one. Done again
    /// after a stop in between, it does the rest.
    fn remove(&self, game: &str, environment: &str) -> Result<()> {
        let gone = self.environments.removed(environment).unwrap_or(false);
        // Without its record a prefix is not known to be this game's: nothing of it goes.
        let removed = if self.gone(environment) && !gone {
            Ok(())
        } else {
            self.environments.remove_environment(environment)
        };
        // Also when only a part of its files is left: a Play must not look for a setup that is
        // gone. The question stays, and answering again removes the rest.
        if removed.is_err() && !self.environments.removed(environment).unwrap_or(false) {
            return removed;
        }
        self.forget(game, environment)?;
        removed
    }

    /// The game no longer names `environment`: its next Play makes a new one.
    fn forget(&self, game: &str, environment: &str) -> Result<()> {
        mygs_runners::update_game_settings(&self.settings, game, |settings| {
            if settings.environment_id.as_deref() == Some(environment) {
                settings.environment_id = None;
            }
            Ok(())
        })?;
        Ok(())
    }
}

/// What the store says of the game's cloud progress: no question when it is in the cloud.
pub fn question_for(
    cloud: Result<CloudState, mygs_store_contract::StoreError>,
) -> Option<Question> {
    match cloud {
        Ok(CloudState::NotTracked) => Some(Question::NoCloud),
        Err(error) if error.category == ErrorCategory::Unsupported => Some(Question::NoCloud),
        Ok(CloudState::Synced { .. } | CloudState::RemoteNewer) => None,
        // Unknown counts as not uploaded: the saves stay until the owner answers.
        Ok(CloudState::LocalNewer | CloudState::Conflict { .. }) | Err(_) => {
            Some(Question::NotUploaded)
        }
    }
}

/// Uploads the game's progress through its store (`cloud`). `None` only once the store says the
/// cloud has it: the saves are deleted next. Else the question that is left, and whether the
/// progress is uploaded and only other files are left (`confirms`: `Store::confirms_uploads`).
fn upload_through(
    cloud: &dyn Fn(CloudRequest) -> Result<CloudState, mygs_store_contract::StoreError>,
    confirms: bool,
) -> (Option<Question>, bool) {
    let request = match cloud(CloudRequest::State) {
        Ok(CloudState::LocalNewer) => CloudRequest::UploadAfterExit,
        Ok(CloudState::Conflict { .. }) => CloudRequest::Resolve(CloudChoice::Local),
        state => return (question_for(state), false),
    };
    // There was something to upload, so `Synced` means that it went.
    let answer = cloud(request);
    let uploaded = confirms && matches!(answer, Ok(CloudState::Synced { .. }));
    if let failed @ Some(_) = question_for(answer) {
        return (failed, false);
    }
    // An upload's own answer may only mean that nothing is pending: the state is what is proven.
    let left = question_for(cloud(CloudRequest::State));
    (left, uploaded && left == Some(Question::NoCloud))
}

// ---- The host side ----

pub(super) fn uninstalls(shared: &Shared) -> Uninstalls {
    let config = shared.options.library.config_root();
    let data = mygs_library::layout::data(&shared.options.library.data_home);
    Uninstalls {
        journal: data.join(JOURNAL),
        environments: EnvironmentStore::new(config.clone(), data),
        settings: config,
        local_games: shared.options.library.local_games.clone(),
    }
}

impl Question {
    fn page_id(self) -> &'static str {
        match self {
            Question::NotUploaded => "saves-not-uploaded",
            Question::NoCloud => "saves-no-cloud",
        }
    }
    /// The first choice is the safe default. Both follow the owner's remote uninstall switch.
    fn page(self, body: Option<[String; 2]>) -> Result<question::Question> {
        let (title, safe, removes) = match self {
            Question::NotUploaded => (
                "لم يُرفع آخر تقدم",
                ("upload", "Upload first", "الرفع أولًا"),
                ("Delete saves", "حذف ملفات الحفظ"),
            ),
            Question::NoCloud => (
                "إزالة ملفات الحفظ أيضًا؟",
                ("keep", "No", "لا"),
                ("Yes", "نعم"),
            ),
        };
        let mut page = json!({
            "id": self.page_id(),
            "title": self.title(),
            "translations": {"ar": {"title": title}},
            "reach": "remote_switch",
            "choices": [
                {"id": safe.0, "label": safe.1, "role": "safe", "default": true,
                 "switch": "uninstall", "translations": {"ar": {"label": safe.2}}},
                {"id": "delete", "label": removes.0, "role": "danger",
                 "switch": "uninstall", "translations": {"ar": {"label": removes.1}}},
            ],
        });
        if let Some([english, arabic]) = body {
            page["body"] = json!(english);
            page["translations"]["ar"]["help"] = json!(arabic);
        }
        question::sanitize(serde_json::from_value(page)?)
    }
}

impl Pending {
    /// The question still without an answer.
    pub(super) fn open(&self) -> Option<Question> {
        self.question.filter(|_| self.choice.is_none())
    }
    /// It waits for an answer, and `asked` (none: a new one) is that question word for word: a
    /// host that stopped between the journal and the record left another text there.
    fn waits_for(&self, asked: Option<&question::Question>) -> bool {
        let Some(open) = self.open() else {
            return false;
        };
        asked.is_none_or(|asked| {
            open.page(self.line())
                .is_ok_and(|now| now.id == asked.id && now.body == asked.body)
        })
    }
    /// The question's body: what the host could not do, or that the progress is safe, and that the setup's copies go too.
    fn line(&self) -> Option<[String; 2]> {
        let uploaded = [
            "Your progress is uploaded. Other files here are not.",
            "تم رفع تقدمك. الملفات الأخرى هنا لم تُرفع.",
        ];
        let copies = [
            "Deleting the saves also deletes the stored copies of the game's Windows setup.",
            "حذف ملفات الحفظ يحذف أيضًا النسخ المخزنة من تجهيز Windows للعبة.",
        ];
        let line = match self.refused {
            Some(why) => Some(why.lines(&self.title, if self.copies { 40 } else { 80 })),
            None => self.uploaded.then(|| uploaded.map(str::to_owned)),
        };
        if !self.copies {
            return line;
        }
        Some(match line {
            Some([english, arabic]) => [
                format!("{english} {}", copies[0]),
                format!("{arabic} {}", copies[1]),
            ],
            None => copies.map(str::to_owned),
        })
    }
}

fn new_record(
    game: &str,
    pending: &Pending,
    asks: Question,
    background: bool,
) -> Result<NewRecord> {
    Ok(NewRecord {
        subject: Subject::UninstallSaves { game: game.into() },
        origin: pending.device.clone(),
        approval: false,
        background,
        game: Some(game.into()),
        game_title: Some(pending.title.clone()),
        question: asks.page(pending.line())?,
        expires: None,
    })
}

/// `background`: nobody waits for it, as after a failed upload.
fn ask(shared: &Shared, game: &str, pending: &Pending, asks: Question, background: bool) {
    let asked = new_record(game, pending, asks, background)
        .map_err(AskRefusal::from)
        .and_then(|new| super::ask_control::post(shared, new));
    if let Err(AskRefusal::Storage(error)) = asked {
        log("saves question not asked", &error);
    }
}

fn journal_now(shared: &Shared) -> Option<BTreeMap<String, Pending>> {
    match uninstalls(shared).pending() {
        Ok(games) => Some(games),
        Err(error) => {
            log("uninstall journal unreadable", &error);
            None
        }
    }
}

/// The game's saves question has ended, or the journal waits for another one than `asked`: a host
/// stopped between the two. A journal that cannot be read ends nothing.
pub(super) fn over(shared: &Shared, game: &str, asked: Option<&question::Question>) -> bool {
    journal_now(shared).is_some_and(|games| games.get(game).is_none_or(|p| !p.waits_for(asked)))
}

/// Ends the notices of refusals without a question that are over (blocking; the sweep).
pub(super) fn settle_notices(shared: &Shared) {
    if let Some(games) = journal_now(shared) {
        let refused = |(game, p): (&String, &Pending)| {
            (p.refused.is_some() && p.question.is_none()).then(|| refused_key(game))
        };
        let keep: Vec<String> = games.iter().filter_map(refused).collect();
        shared.notifications.resolve_stale(REFUSED_KEY, &keep);
    }
}

/// The question of every entry that waits for one.
pub(super) fn waiting(shared: &Shared) -> Vec<NewRecord> {
    journal_now(shared)
        .unwrap_or_default()
        .iter()
        .filter_map(|(game, pending)| new_record(game, pending, pending.open()?, true).ok())
        .collect()
}

/// At host start: a host that stopped between removing an environment and writing its journal
/// left an entry nothing can answer.
pub(super) fn finish_interrupted(shared: &Shared) {
    if let Err(error) = uninstalls(shared).finish_interrupted() {
        log("interrupted uninstall not finished", &error);
    }
}

pub(super) fn log(message: &str, error: &anyhow::Error) {
    mygs_library::log::line(
        "uninstall",
        &format!(
            "{message}: {}",
            mygs_library::log::redact(&format!("{error:#}"))
        ),
    );
}

/// Uploads through the store an entry names, one upload of the game at a time.
fn store_upload<'a>(
    shared: &'a Arc<Shared>,
    game: &'a str,
) -> impl Fn(&mut Pending) -> Option<Question> + 'a {
    move |pending: &mut Pending| {
        let gate = super::uninstall_upload::gate(game);
        let _one = super::lock(&gate);
        let id = pending.game.clone();
        upload_with(shared, pending, &|store, request| store.cloud(&id, request))
    }
}

type Cloud<'a> =
    &'a dyn Fn(&dyn Store, CloudRequest) -> Result<CloudState, mygs_store_contract::StoreError>;

fn upload_with(shared: &Shared, pending: &mut Pending, ask: Cloud) -> Option<Question> {
    let (left, uploaded) = shared
        .stores
        .store_registry()
        .and_then(|stores| stores.get(&pending.store))
        .map_or((Some(Question::NotUploaded), false), |store| {
            let cloud = |request| ask(store.as_ref(), request);
            upload_through(&cloud, store.confirms_uploads())
        });
    // An upload before the removal may have said so already.
    pending.uploaded = left == Some(Question::NoCloud) && (uploaded || pending.uploaded);
    left
}

/// The entry of the uninstall `job`.
pub(super) fn entry_of(shared: &Shared, job: &str) -> Option<(String, Pending)> {
    let games = journal_now(shared)?;
    games.into_iter().find(|(_, p)| p.job == job)
}

/// Whether an ended uninstall of `game` still has something to ask or to finish. The entry of a
/// job that was cancelled may stay a moment longer; its end finds it by the job, never by the game.
pub(super) async fn waits(shared: &Arc<Shared>, game: String) -> Result<bool> {
    let shared = shared.clone();
    blocking(move || {
        let games = uninstalls(&shared).pending()?;
        Ok(games
            .get(&game)
            .is_some_and(|p| p.ended || p.removed || p.lost))
    })
    .await
}

/// `Uninstalls::back` (blocking). A journal that cannot be read says nothing.
pub(super) fn game_back(shared: &Shared, uninstall: &JobRecord) -> bool {
    uninstalls(shared).back(&uninstall.id).unwrap_or(false)
}

/// The upload before the store's job removes anything (blocking, under the game's gate). It
/// never picks a side, never runs without a file to upload or beside the game, and only
/// `Synced` ends the question.
pub(super) fn upload_before(shared: &Arc<Shared>, game: &str, mut pending: Pending) {
    let uninstalls = uninstalls(shared);
    let files = uninstalls.environments.has_user_files(&pending.environment);
    if !files.unwrap_or(false) || shared.running_game().as_deref() == Some(game) {
        return;
    }
    let id = pending.game.clone();
    let refused = || {
        let code = mygs_store_contract::codes::STORE_FAILED;
        Err(mygs_store_contract::StoreError::new(
            ErrorCategory::Internal,
            code,
            "Not decided before an uninstall",
        ))
    };
    let left = upload_with(shared, &mut pending, &|store, request| match request {
        CloudRequest::Resolve(_) => refused(),
        request => match store.cloud(&id, request) {
            Ok(CloudState::RemoteNewer) => refused(),
            state => state,
        },
    });
    match uninstalls.uploaded_before(&pending.job, left, pending.uploaded) {
        Ok(Some((game, pending))) => match pending.open() {
            Some(question) => tell_again(shared, &game, &pending, question),
            None => super::ask_control::settle(shared),
        },
        Ok(None) => {}
        Err(error) => log("upload before the uninstall not noted", &error),
    }
}

/// Before the store's job is queued: the game's own environment, the question it needs, and
/// whether the environment has stored copies.
/// `None` when the game has no environment of its own.
pub(super) async fn prepare(
    shared: &Arc<Shared>,
    game: &str,
    store: &str,
    source_game: &str,
) -> Option<(String, Option<Question>, bool)> {
    let (shared, game, store, source_game) = (
        shared.clone(),
        game.to_owned(),
        store.to_owned(),
        source_game.to_owned(),
    );
    blocking(move || {
        let uninstalls = uninstalls(&shared);
        let environment = uninstalls.own_environment(&game)?;
        let question = uninstalls.question(&environment, || {
            shared
                .stores
                .store_registry()
                .and_then(|stores| stores.get(&store))
                .map_err(|_| {
                    mygs_store_contract::StoreError::new(
                        ErrorCategory::Internal,
                        mygs_store_contract::codes::STORE_FAILED,
                        "The store is unavailable",
                    )
                })
                .and_then(|store| {
                    within(CLOUD_LOOK, move || {
                        store.cloud(&source_game, CloudRequest::State)
                    })
                })
        });
        let copies = uninstalls.environments.copies_of(&environment);
        let copies = copies.is_ok_and(|copies| !copies.is_empty());
        Some((environment, question, copies))
    })
    .await
}

/// Shorter than the app and a paired device wait for the answer to an uninstall.
const CLOUD_LOOK: std::time::Duration = std::time::Duration::from_secs(10);

/// What `look` answers within `limit`. A slower one ends by itself, and what it says is not used.
fn within<T: Send + 'static>(
    limit: std::time::Duration,
    look: impl FnOnce() -> Result<T, mygs_store_contract::StoreError> + Send + 'static,
) -> Result<T, mygs_store_contract::StoreError> {
    let (answer, answered) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || answer.send(look()));
    answered.recv_timeout(limit).unwrap_or_else(|_| {
        Err(mygs_store_contract::StoreError::new(
            ErrorCategory::Temporary,
            mygs_store_contract::codes::CLOUD_UNAVAILABLE,
            "The store did not answer in time",
        ))
    })
}

/// The store's job was queued: the journal keeps the uninstall, and the question is posted.
pub(super) async fn begin(shared: &Arc<Shared>, game: String, pending: Pending) {
    let job = pending.job.clone();
    let host = shared.clone();
    blocking(move || {
        let shared = host;
        let question = pending.question;
        match uninstalls(&shared).begin(&game, pending.clone()) {
            Ok(()) => {
                if let Some(question) = question {
                    ask(&shared, &game, &pending, question, false);
                }
            }
            Err(error) => log("uninstall not journaled", &error),
        }
    })
    .await;
    // A job that ended before the journal had it found nothing to finish.
    let ended = shared.stores.registry().get(&job);
    if let Some(completed) = ended.and_then(|record| ended_uninstall(&record)) {
        job_ended(shared, job, completed).await;
    }
}

const REFUSED_KEY: &str = "uninstall-refused:";

/// The notice of an uninstall without a question whose Windows setup could not be removed.
fn refused_key(game: &str) -> String {
    format!("{REFUSED_KEY}{game}")
}

/// The open question says what the journal says now. While an answer runs, that answer does it.
fn tell_again(shared: &Shared, game: &str, pending: &Pending, asks: Question) {
    let told = new_record(game, pending, asks, false)
        .map_err(AskRefusal::from)
        .and_then(|new| super::ask_control::post_unless_answering(shared, new));
    if let Err(AskRefusal::Storage(error)) = told {
        log("saves question not asked", &error);
    }
    super::ask_control::settle(shared);
}

/// A store's uninstall job ended (job events and the start-up pass).
pub(super) async fn job_ended(shared: &Arc<Shared>, job: String, completed: bool) {
    end_job(shared, job, completed, false).await;
}

async fn end_job(shared: &Arc<Shared>, job: String, completed: bool, retry: bool) {
    let shared = shared.clone();
    blocking(move || {
        let known = journal_now(&shared).unwrap_or_default();
        let (game, entry) = known.iter().find(|(_, p)| p.job == job).unzip();
        let game = game.cloned().unwrap_or_default();
        let upload = store_upload(&shared, &game);
        // Nothing goes under an upload that outlasted its time.
        drop(super::lock(&super::uninstall_upload::gate(&game)));
        // Each job tells its end twice; only a host start or an answer tries again.
        if !retry && entry.is_some_and(|p| p.ended) {
            return;
        }
        let was_refused = entry.is_some_and(|p| p.refused.is_some());
        match uninstalls(&shared).job_ended(&job, completed, &upload) {
            Ok(Some((game, pending, Done::Asked(question)))) if was_refused => {
                tell_again(&shared, &game, &pending, question);
            }
            // An answer may be running already, so an open question is not posted again here:
            // the sweep adds only one that is missing.
            Ok(Some((_, _, Done::Asked(_)))) => super::ask_control::settle(&shared),
            Ok(Some((game, pending, Done::UploadFailed))) => {
                if let Some(question) = pending.question {
                    ask(&shared, &game, &pending, question, true);
                }
            }
            Ok(Some((game, pending, Done::Refused(why)))) => match pending.question {
                Some(question) => {
                    tell_again(&shared, &game, &pending, question);
                }
                None => {
                    let line = format!("{}. {}", pending.title, why.words()[0]);
                    let title = "Windows setup not removed";
                    let (kind, severity) = (Kind::Event, Severity::Warning);
                    let key = refused_key(&game);
                    shared
                        .notifications
                        .post(&key, kind, severity, title, &line, None);
                }
            },
            // Without an entry too: a Play may have ended it before the tick (`Entries`) saw it.
            Ok(_) => super::ask_control::settle(&shared),
            Err(error) => {
                log("environment not removed after uninstall", &error);
                // An answer that could not be carried out is asked for again.
                super::ask_control::settle(&shared);
            }
        }
    })
    .await;
}

/// Ends the questions of lost ends whose game the library lists as installed after all, for
/// example because its drive is there again: the uninstall did not happen, so all of it stays.
/// Blocking, and never under a lock: the library may be loading.
pub(super) fn end_installed(shared: &Shared) -> Result<()> {
    let mut lost = uninstalls(shared).pending()?;
    lost.retain(|_, p| p.lost && !p.removed);
    if lost.is_empty() {
        return Ok(());
    }
    {
        let library = shared.library.0.blocking_lock();
        lost.retain(|game, _| library.installed(game));
    }
    let ended = uninstalls(shared).supersede(&|game, p| {
        p.lost && !p.removed && lost.get(game).is_some_and(|l| l.job == p.job)
    })?;
    if !ended.is_empty() {
        let line = "saves question ended: the game is still installed";
        mygs_library::log::line("uninstall", line);
    }
    Ok(())
}

/// The store is there, in use, and can list its games. Otherwise the library lacks them, which
/// says nothing about whether one is installed (blocking).
fn store_lists_games(shared: &Shared, store: &str) -> Result<()> {
    let stores = shared.stores.store_registry()?;
    ensure!(stores.is_added(store), "The store {store} is not in use");
    stores.get(store)?.library()?;
    Ok(())
}

/// Before an answer about `game` is carried out: after a lost end the library is read again,
/// as what it said when the question was asked may be wrong. An error stops the answer.
pub(super) async fn look_again(shared: &Arc<Shared>, game: &str) -> Result<()> {
    let (host, id) = (shared.clone(), game.to_owned());
    let lost = blocking(move || {
        let games = uninstalls(&host).pending()?;
        let lost = games.get(&id).filter(|p| p.lost && !p.removed);
        if let Some(entry) = lost {
            store_lists_games(&host, &entry.store)?;
        }
        anyhow::Ok(lost.is_some())
    });
    if !lost.await? {
        return Ok(());
    }
    shared.library.reload_because("uninstall-lost").await;
    let host = shared.clone();
    blocking(move || end_installed(&host)).await
}

/// Uninstalls whose job ended while the host was down, or whose job event was lost, are
/// finished: those of `store`, which was just added, or all.
pub(super) async fn resume(shared: &Arc<Shared>, store: Option<&str>) {
    let pending = {
        let shared = shared.clone();
        blocking(move || uninstalls(&shared).pending()).await
    };
    let pending = match pending {
        Ok(pending) => pending,
        Err(error) => return log("uninstall journal unreadable", &error),
    };
    let registry = shared.stores.registry();
    let its = |p: &Pending| !p.removed && store.is_none_or(|store| p.store == store);
    for (game, entry) in pending.into_iter().filter(|(_, p)| its(p)) {
        match registry.get(&entry.job).map(|r| r.phase) {
            // It waits for an answer, also when an earlier one was refused.
            _ if entry.lost => {}
            // Known to be over, also when the list of jobs forgot it.
            _ if entry.ended => end_job(shared, entry.job, true, true).await,
            Some(JobPhase::Completed) => job_ended(shared, entry.job, true).await,
            Some(JobPhase::Failed | JobPhase::Cancelled) => {
                job_ended(shared, entry.job, false).await
            }
            // An end that could not be written, for example on a full disk.
            None => {
                // This runs again once an extension's store is added, else at the next start.
                let (host, store) = (shared.clone(), entry.store.clone());
                let listed = blocking(move || store_lists_games(&host, &store)).await;
                if let Err(error) = listed {
                    log("a lost uninstall end waits for its store", &error);
                    continue;
                }
                // The first load may have been read before the stores were registered.
                shared.library.reload_because("uninstall-lost").await;
                if shared.library.0.lock().await.installed(&game) {
                    job_ended(shared, entry.job, false).await;
                    continue;
                }
                let host = shared.clone();
                blocking(move || match uninstalls(&host).job_lost(&entry.job) {
                    Ok(()) => super::ask_control::settle(&host),
                    // Tried again at the next host start.
                    Err(error) => log("uninstall not finished", &error),
                })
                .await;
            }
            Some(_) => {}
        }
    }
}

/// A download or import of a game whose saves question is open ends that question.
pub(super) async fn install_started(shared: &Arc<Shared>, record: &JobRecord) {
    if !matches!(record.kind, JobKind::Download | JobKind::Import) {
        return;
    }
    let (shared, store, game) = (shared.clone(), record.store.clone(), record.game_id.clone());
    blocking(move || {
        let Some(game) = game else { return };
        let ended = uninstalls(&shared)
            .supersede(&|_, p| p.store == store && game == format!("{}:{}", p.store, p.game));
        end_questions(&shared, ended);
    })
    .await;
}

fn end_questions(shared: &Shared, ended: Result<Vec<String>>) {
    match ended {
        Ok(ended) if ended.is_empty() => {}
        Ok(_) => {
            super::ask_control::settle(shared);
            mygs_library::log::line("uninstall", "saves question ended: the game is back");
        }
        Err(error) => log("uninstall journal unreadable", &error),
    }
}

/// The entries of the journal as last seen: a Play in another process ends one of them.
pub(super) struct Entries {
    changed: Option<std::time::SystemTime>,
    games: Vec<String>,
}

impl Entries {
    pub(super) fn read(shared: &Shared) -> Self {
        let mut seen = Self {
            changed: None,
            games: Vec::new(),
        };
        seen.one_ended(shared);
        seen
    }
    /// Whether an entry went since the last call (blocking). An unchanged file is not read.
    pub(super) fn one_ended(&mut self, shared: &Shared) -> bool {
        let file = uninstalls(shared).journal;
        let changed = std::fs::metadata(file).and_then(|m| m.modified()).ok();
        if changed == self.changed {
            return false;
        }
        let Some(games) = journal_now(shared) else {
            return false;
        };
        self.changed = changed;
        let ended = self.games.iter().any(|game| !games.contains_key(game));
        self.games = games.into_keys().collect();
        ended
    }
}

/// A Play acquired the game's environment (`journal` beside MyGS's data): an open saves
/// question of the game ends; the daemon sees it (`Entries`) and closes its record.
pub(crate) fn played_again(data: &std::path::Path, game: &str) -> Result<bool> {
    let uninstalls = Uninstalls {
        journal: data.join(JOURNAL),
        environments: EnvironmentStore::new(PathBuf::new(), data.to_path_buf()),
        settings: PathBuf::new(),
        local_games: PathBuf::new(),
    };
    Ok(!uninstalls.supersede(&|g, _| g == game)?.is_empty())
}

/// A job event of the registry: an uninstall's end moves its environment on.
pub(super) fn ended_uninstall(record: &JobRecord) -> Option<bool> {
    (record.kind == JobKind::Uninstall && record.phase.finished())
        .then(|| record.phase == JobPhase::Completed)
}

fn parse_choice(choice: Option<&Value>) -> Option<Choice> {
    match choice.and_then(Value::as_str) {
        Some("upload") => Some(Choice::Upload),
        Some("delete") => Some(Choice::Delete),
        Some("keep") => Some(Choice::Keep),
        _ => None,
    }
}

/// What the answer to the game's question does (blocking; an upload takes a while).
pub(super) fn effect(
    shared: &Arc<Shared>,
    game: &str,
    choice: &str,
    host: &str,
) -> Result<(Finish, Value)> {
    let choice = parse_choice(Some(&json!(choice))).context("Choose one of the offered answers")?;
    let upload = store_upload(shared, game);
    let known = journal_now(shared).unwrap_or_default();
    if known.get(game).is_some_and(|p| p.ended) {
        // Nothing goes under an upload that outlasted its time.
        drop(super::lock(&super::uninstall_upload::gate(game)));
    }
    let (pending, done) = uninstalls(shared).answer(game, choice, &upload)?.unzip();
    // The store does not hold every file: the player may keep the saves instead. Or the host
    // could not do it: the same question says why.
    if let (Some(pending), Some(Done::UploadFailed | Done::Refused(_))) = (&pending, &done)
        && let Some(question) = pending.question
    {
        // Also when the upload just failed: its text may be about an earlier refusal.
        let next = Finish::Next(Box::new(question.page(pending.line())?));
        let retry = done == Some(Done::UploadFailed) && question == Question::NotUploaded;
        let word = if retry { "upload-failed" } else { "asked" };
        return Ok((next, json!({"done": word})));
    }
    let mut reply = answered(done.as_ref(), host);
    if let Some(Done::Kept(path)) = done {
        // For the owner; a device's reply loses it (`ask_control::answer`).
        reply["kept"] = json!(path);
    }
    Ok((Finish::Done, reply))
}

/// The reply to an answer. A kept answer names the host, never the path.
fn answered(done: Option<&Done>, host: &str) -> Value {
    match done {
        None => json!({"done": "nothing", "reason": "The game was installed again"}),
        Some(Done::Kept(_)) => {
            json!({"done": "kept", "message": format!("Saves kept on {host}")})
        }
        Some(Done::UploadFailed | Done::Refused(_)) => json!({"done": "upload-failed"}),
        Some(Done::Waiting | Done::Uploading) => json!({"done": "waiting"}),
        Some(Done::Abandoned) => {
            json!({"done": "nothing", "reason": "Another game uses this Windows setup"})
        }
        Some(_) => json!({"done": "removed"}),
    }
}

/// Every form this question takes.
#[cfg(test)]
pub(super) fn samples() -> Vec<question::Question> {
    let all = [Question::NotUploaded, Question::NoCloud];
    all.map(|asks| asks.page(None).unwrap()).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_runners::WindowsArch;
    use std::fs;

    const GAME: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    fn fixture() -> (tempfile::TempDir, Uninstalls, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        let data = temp.path().join("data");
        let uninstalls = Uninstalls {
            journal: data.join(JOURNAL),
            environments: EnvironmentStore::new(config.clone(), data),
            local_games: config.join("local-games.json"),
            settings: config,
        };
        let prefix = uninstalls
            .environments
            .create("game-1111", WindowsArch::Win64)
            .unwrap()
            .prefix;
        let save = prefix.join("drive_c/users/steamuser/Saved Games/g/save.dat");
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, b"save").unwrap();
        fs::write(prefix.join("system.reg"), b"reg").unwrap();
        mygs_runners::update_game_settings(&uninstalls.settings, GAME, |s| {
            s.environment_id = Some("game-1111".into());
            Ok(())
        })
        .unwrap();
        (temp, uninstalls, prefix)
    }

    fn pending(question: Option<Question>) -> Pending {
        Pending {
            title: "Hades".into(),
            store: "gog".into(),
            game: "1".into(),
            job: "j1".into(),
            environment: "game-1111".into(),
            question,
            choice: None,
            removed: false,
            ended: false,
            device: None,
            uploaded: false,
            refused: None,
            lost: false,
            copies: false,
        }
    }

    fn never(_: &mut Pending) -> Option<Question> {
        panic!("no upload expected")
    }

    /// The player's folder, readable or not. Root reads it anyway: `None`.
    fn close(prefix: &std::path::Path, closed: bool) -> Option<()> {
        use std::os::unix::fs::PermissionsExt;
        let user = prefix.join("drive_c/users/steamuser");
        let mode = if closed { 0o000 } else { 0o700 };
        fs::set_permissions(&user, fs::Permissions::from_mode(mode)).unwrap();
        (!closed || fs::read_dir(&user).is_err()).then_some(())
    }

    #[test]
    fn a_cloud_that_does_not_answer_counts_as_not_uploaded() {
        let (hold, held) = std::sync::mpsc::channel::<()>();
        let slow = within(std::time::Duration::from_millis(20), move || {
            let _ = held.recv();
            Ok(CloudState::NotTracked)
        });
        assert_eq!(question_for(slow), Some(Question::NotUploaded));
        drop(hold);
        let quick = within(CLOUD_LOOK, || Ok(CloudState::NotTracked));
        assert_eq!(question_for(quick), Some(Question::NoCloud));
    }

    #[test]
    fn a_refused_removal_says_why_and_the_next_answer_tries_again() {
        // Answered before the store's job ended, or not at all.
        for before in [None, Some(Choice::Upload)] {
            let (_t, uninstalls, prefix) = fixture();
            uninstalls
                .begin(GAME, pending(Some(Question::NotUploaded)))
                .unwrap();
            if let Some(choice) = before {
                let (_, done) = uninstalls.answer(GAME, choice, &never).unwrap().unwrap();
                assert_eq!(done, Done::Waiting);
            }
            if close(&prefix, true).is_none() {
                return;
            }
            let why = Done::Refused(Refusal::Unreadable);
            let (_, entry, done) = uninstalls.job_ended("j1", true, &never).unwrap().unwrap();
            assert_eq!(done, why);
            // Open again, with the reason and the game's name.
            assert_eq!(entry.open(), Some(Question::NotUploaded));
            let asked = new_record(GAME, &entry, Question::NotUploaded, false).unwrap();
            let line = asked.question.body.unwrap();
            assert!(
                line.contains("Hades") && line.contains("cannot be read"),
                "{line}"
            );

            // Never "waiting": the job is over. Nothing goes and nothing is uploaded.
            for choice in [Choice::Upload, Choice::Delete] {
                let (entry, done) = uninstalls.answer(GAME, choice, &never).unwrap().unwrap();
                assert_eq!(done, why);
                assert_eq!(entry.open(), Some(Question::NotUploaded));
            }
            close(&prefix, false);
            let save = prefix.join("drive_c/users/steamuser/Saved Games/g/save.dat");
            assert_eq!(fs::read(save).unwrap(), b"save");
            let (_, done) = uninstalls
                .answer(GAME, Choice::Delete, &never)
                .unwrap()
                .unwrap();
            assert_eq!(done, Done::Removed);
            assert!(!prefix.exists() && uninstalls.pending().unwrap().is_empty());
        }
    }

    /// The setup of `fixture` with two copies, one of them of an earlier setup, and another
    /// game's copy, which is never this answer's.
    fn with_copies(uninstalls: &Uninstalls) -> impl Fn() -> Vec<String> + use<> {
        let copies = uninstalls.environments.data_root().unwrap();
        let copies = copies.join("environment-snapshots");
        for copy in ["game-1111/one", "game-1111/two", "game-2222/one"] {
            fs::create_dir_all(copies.join(copy).join("prefix")).unwrap();
        }
        fs::write(copies.join("game-1111/two/earlier-setup"), b"").unwrap();
        let store = uninstalls.environments.clone();
        move || {
            assert_eq!(store.copies_of("game-2222").unwrap(), ["one"]);
            store.copies_of("game-1111").unwrap()
        }
    }

    #[test]
    fn deleting_the_saves_deletes_the_setups_copies_and_no_other_answer_does() {
        for (question, choice, before, told, left) in [
            (Question::NoCloud, Choice::Delete, false, true, 0),
            (Question::NoCloud, Choice::Delete, true, true, 0),
            (Question::NotUploaded, Choice::Delete, false, true, 0),
            (Question::NoCloud, Choice::Keep, false, true, 2),
            (Question::NotUploaded, Choice::Upload, false, true, 2),
            // Asked by a host from before this, or before there was a copy.
            (Question::NoCloud, Choice::Delete, false, false, 2),
        ] {
            let (_t, uninstalls, prefix) = fixture();
            let copies = with_copies(&uninstalls);
            let entry = Pending {
                copies: told,
                ..pending(Some(question))
            };
            let line = entry.line();
            assert_eq!(line.is_some(), told);
            uninstalls.begin(GAME, entry).unwrap();
            let answer = || uninstalls.answer(GAME, choice, &|_| None).unwrap().unwrap();
            if before {
                assert_eq!(answer().1, Done::Waiting);
                assert_eq!(copies().len(), 2);
                uninstalls.job_ended("j1", true, &never).unwrap();
            } else {
                uninstalls.job_ended("j1", true, &never).unwrap();
                assert_eq!(copies().len(), 2, "nothing before the answer");
                answer();
            }
            assert!(!prefix.exists());
            assert_eq!(copies().len(), left, "{question:?} {choice:?}");
        }
    }

    #[test]
    fn every_text_of_the_question_fits_also_with_a_long_title() {
        let reasons = [
            None,
            Some(Refusal::InUse),
            Some(Refusal::LinkedFolder),
            Some(Refusal::Unreadable),
            Some(Refusal::Other),
        ];
        for refused in reasons {
            for copies in [false, true] {
                let entry = Pending {
                    title: "W".repeat(200),
                    uploaded: true,
                    refused,
                    copies,
                    ..pending(Some(Question::NoCloud))
                };
                let page = Question::NoCloud.page(entry.line());
                let body = page.unwrap().body.unwrap();
                assert_eq!(body.contains("stored copies"), copies, "{body}");
            }
        }
    }

    #[test]
    fn copies_stay_when_the_job_fails_or_nothing_is_asked() {
        for (question, completed) in [(Some(Question::NoCloud), false), (None, true)] {
            let (_t, uninstalls, _) = fixture();
            let copies = with_copies(&uninstalls);
            if question.is_none() {
                let user = uninstalls.environments.data_root().unwrap();
                let user = user.join("environments/game-1111/drive_c/users/steamuser");
                fs::remove_dir_all(user).unwrap();
            }
            let entry = Pending {
                copies: true,
                ..pending(question)
            };
            uninstalls.begin(GAME, entry).unwrap();
            if question.is_some() {
                uninstalls.answer(GAME, Choice::Delete, &never).unwrap();
            }
            uninstalls.job_ended("j1", completed, &never).unwrap();
            assert_eq!(copies().len(), 2);
        }
    }

    #[test]
    fn a_refused_delete_keeps_the_copies_until_it_works() {
        let (_t, uninstalls, prefix) = fixture();
        let copies = with_copies(&uninstalls);
        let entry = Pending {
            copies: true,
            ..pending(Some(Question::NoCloud))
        };
        uninstalls.begin(GAME, entry).unwrap();
        if close(&prefix, true).is_none() {
            return;
        }
        uninstalls.job_ended("j1", true, &never).unwrap();
        let delete = || uninstalls.answer(GAME, Choice::Delete, &never).unwrap();
        let (entry, done) = delete().unwrap();
        assert_eq!(done, Done::Refused(Refusal::Unreadable));
        assert_eq!(copies().len(), 2);
        let [line, _] = entry.line().unwrap();
        assert!(
            line.contains("Hades") && line.contains("stored copies"),
            "{line}"
        );
        close(&prefix, false);
        assert_eq!(delete().unwrap().1, Done::Removed);
        assert!(copies().is_empty());
    }

    #[test]
    fn a_refused_removal_without_a_question_is_tried_again() {
        let (_t, uninstalls, prefix) = fixture();
        uninstalls.begin(GAME, pending(None)).unwrap();
        if close(&prefix, true).is_none() {
            return;
        }
        let ended = || uninstalls.job_ended("j1", true, &never).unwrap().unwrap().2;
        assert_eq!(ended(), Done::Refused(Refusal::Unreadable));
        assert_eq!(
            uninstalls.pending().unwrap()[GAME].refused,
            Some(Refusal::Unreadable)
        );
        // By now the store's word that the cloud has the saves is old: the player decides.
        close(&prefix, false);
        assert_eq!(ended(), Done::Asked(Question::NoCloud));
        let save = prefix.join("drive_c/users/steamuser/Saved Games/g/save.dat");
        assert_eq!(fs::read(save).unwrap(), b"save");
        assert_eq!(uninstalls.pending().unwrap()[GAME].refused, None);
        let (_, done) = uninstalls
            .answer(GAME, Choice::Delete, &never)
            .unwrap()
            .unwrap();
        assert_eq!(done, Done::Removed);
    }

    #[test]
    fn an_uninstall_whose_end_was_lost_asks_before_saves_go() {
        for (question, choice) in [
            (None, None),
            (Some(Question::NoCloud), Some(Choice::Delete)),
        ] {
            let (_t, uninstalls, prefix) = fixture();
            let entry = Pending {
                choice,
                ..pending(question)
            };
            uninstalls.begin(GAME, entry).unwrap();
            uninstalls.job_lost("j1").unwrap();
            let left = uninstalls.pending().unwrap().remove(GAME).unwrap();
            assert_eq!(left.open(), Some(Question::NoCloud), "{question:?}");
            // Its job does not run, so no answer is late for it and a Play stops nothing.
            assert!(uninstalls.answer(GAME, Choice::Upload, &never).is_err());
            // The game may still be there: its whole setup stays until the answer.
            assert!(prefix.join("system.reg").is_file());
            let save = prefix.join("drive_c/users/steamuser/Saved Games/g/save.dat");
            assert_eq!(fs::read(save).unwrap(), b"save");
            let answered = uninstalls.answer(GAME, Choice::Delete, &never).unwrap();
            assert_eq!(answered.unwrap().1, Done::Removed);
            assert!(!prefix.exists());
        }
        let (_t, uninstalls, _) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NoCloud)))
            .unwrap();
        uninstalls.job_lost("j1").unwrap();
        assert_eq!(uninstalls.supersede(&|_, _| true).unwrap(), [GAME]);
        assert!(!uninstalls.back("j1").unwrap());
    }

    /// The owner adds a game that plays in the setup while the question is still open.
    #[test]
    fn a_setup_that_became_another_games_stays_whole() {
        for choice in [Choice::Delete, Choice::Keep] {
            let (_t, uninstalls, prefix) = fixture();
            uninstalls
                .begin(GAME, pending(Some(Question::NoCloud)))
                .unwrap();
            uninstalls.job_ended("j1", true, &never).unwrap();
            let games = json!({"games": [{"key": "a", "name": "Mod", "executable": "/g/mod.exe",
                "cwd": "/g", "platform": "windows", "environment_id": "game-1111"}]});
            fs::write(&uninstalls.local_games, "not a list").unwrap();
            let (_, done) = uninstalls.answer(GAME, choice, &never).unwrap().unwrap();
            assert_eq!(done, Done::Refused(Refusal::Other), "unsure");
            fs::write(&uninstalls.local_games, games.to_string()).unwrap();
            let (_, done) = uninstalls.answer(GAME, choice, &never).unwrap().unwrap();
            assert_eq!(done, Done::Abandoned);
            let save = prefix.join("drive_c/users/steamuser/Saved Games/g/save.dat");
            assert_eq!(fs::read(save).unwrap(), b"save");
            assert!(uninstalls.pending().unwrap().is_empty());
        }
    }

    #[test]
    fn a_question_with_an_old_text_is_over() {
        let mut entry = pending(Some(Question::NoCloud));
        let asked = |entry: &Pending| {
            new_record(GAME, entry, Question::NoCloud, true)
                .unwrap()
                .question
        };
        let plain = asked(&entry);
        assert!(entry.waits_for(None) && entry.waits_for(Some(&plain)));
        entry.refused = Some(Refusal::InUse);
        assert!(!entry.waits_for(Some(&plain)));
        let refused = asked(&entry);
        assert!(entry.waits_for(Some(&refused)));
        entry.refused = None;
        assert!(!entry.waits_for(Some(&refused)));
        entry.choice = Some(Choice::Keep);
        assert!(!entry.waits_for(None));
    }

    /// Delete stopped half way, and the player thinks again: what is left is not lost.
    #[test]
    fn another_answer_after_a_half_finished_delete_keeps_what_is_left() {
        use std::os::unix::fs::PermissionsExt;
        for (asked, second) in [
            (Question::NoCloud, Choice::Keep),
            (Question::NotUploaded, Choice::Upload),
        ] {
            let (_t, uninstalls, prefix) = fixture();
            uninstalls.begin(GAME, pending(Some(asked))).unwrap();
            uninstalls.job_ended("j1", true, &never).unwrap();
            // As `remove_environment` leaves it when a file stops it.
            let rest = prefix.with_file_name(".removing-game-1111");
            fs::rename(&prefix, &rest).unwrap();
            let closed = rest.join("drive_c/closed");
            fs::create_dir_all(closed.join("inner")).unwrap();
            let mode = |mode| fs::set_permissions(&closed, fs::Permissions::from_mode(mode));
            mode(0o500).unwrap();
            let (_, done) = uninstalls
                .answer(GAME, Choice::Delete, &never)
                .unwrap()
                .unwrap();
            if done == Done::Removed {
                return; // Root removes it anyway.
            }
            mode(0o700).unwrap();
            assert_eq!(done, Done::Refused(Refusal::Unreadable));
            // What the refused removal did not reach, for certain.
            let save = rest.join("drive_c/users/steamuser/Saved Games/g/left.dat");
            fs::create_dir_all(save.parent().unwrap()).unwrap();
            fs::write(&save, b"left").unwrap();

            let (entry, done) = uninstalls.answer(GAME, second, &never).unwrap().unwrap();
            let kept = if second == Choice::Keep {
                done
            } else {
                assert_eq!(done, Done::UploadFailed);
                assert_eq!(entry.open(), Some(Question::NoCloud));
                assert_eq!(fs::read(&save).unwrap(), b"left");
                let answered = uninstalls.answer(GAME, Choice::Keep, &never);
                answered.unwrap().unwrap().1
            };
            let Done::Kept(kept) = kept else {
                panic!("{kept:?}");
            };
            assert_eq!(
                fs::read(kept.join("Saved Games/g/left.dat")).unwrap(),
                b"left"
            );
            assert!(!rest.exists() && uninstalls.pending().unwrap().is_empty());
        }
    }

    #[test]
    fn a_title_never_costs_the_question() {
        let mut entry = pending(Some(Question::NoCloud));
        entry.title = format!("Ha\u{7}des\n{}", "x".repeat(300));
        for why in [
            Refusal::InUse,
            Refusal::LinkedFolder,
            Refusal::Unreadable,
            Refusal::Other,
        ] {
            entry.refused = Some(why);
            let asked = new_record(GAME, &entry, Question::NoCloud, false).unwrap();
            let line = asked.question.body.unwrap();
            assert!(
                line.contains("Hades") && line.contains(why.words()[0]),
                "{line}"
            );
        }
    }

    /// A store could take an empty save folder for deleted progress.
    #[test]
    fn upload_first_never_uploads_empty_folders() {
        for shared_save in [false, true] {
            let (_t, uninstalls, prefix) = fixture();
            uninstalls
                .begin(GAME, pending(Some(Question::NotUploaded)))
                .unwrap();
            uninstalls.job_ended("j1", true, &never).unwrap();
            fs::remove_dir_all(prefix.join("drive_c/users/steamuser/Saved Games")).unwrap();
            let shared = prefix.join("drive_c/ProgramData/Hades/save.dat");
            if shared_save {
                fs::create_dir_all(shared.parent().unwrap()).unwrap();
                fs::write(&shared, b"save").unwrap();
            }
            let (entry, done) = uninstalls
                .answer(GAME, Choice::Upload, &never)
                .unwrap()
                .unwrap();
            if shared_save {
                // No store has this one: the player decides.
                assert_eq!(done, Done::UploadFailed);
                assert_eq!(entry.open(), Some(Question::NoCloud));
                assert_eq!(fs::read(&shared).unwrap(), b"save");
            } else {
                assert_eq!(done, Done::Removed);
                assert!(!prefix.exists());
            }
        }
    }

    /// A host stopped between the rename of the prefix and the removal of its record.
    #[test]
    fn a_setup_whose_files_are_gone_leaves_no_record_for_a_new_install() {
        let (temp, uninstalls, prefix) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NoCloud)))
            .unwrap();
        uninstalls.job_ended("j1", true, &never).unwrap();
        fs::rename(&prefix, prefix.with_file_name(".removing-game-1111")).unwrap();
        let record = temp.path().join("config/environments/game-1111.json");
        assert!(record.exists());

        uninstalls.finish_interrupted().unwrap();
        assert!(!record.exists(), "a new install would adopt it");
        let settings = mygs_runners::game_settings(&uninstalls.settings, GAME).unwrap();
        assert_eq!(settings.environment_id, None);
        assert!(uninstalls.pending().unwrap()[GAME].open().is_some());
        let answered = uninstalls.answer(GAME, Choice::Keep, &never).unwrap();
        let Done::Kept(kept) = answered.unwrap().1 else {
            panic!("the saves were not kept")
        };
        assert!(kept.join("Saved Games/g/save.dat").is_file());
    }

    /// A host stopped while it deleted what a Delete had moved aside.
    #[test]
    fn what_a_stopped_delete_left_waits_for_an_answer_and_an_upload_keeps_it() {
        let (temp, uninstalls, prefix) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NotUploaded)))
            .unwrap();
        uninstalls.job_ended("j1", true, &never).unwrap();
        fs::rename(&prefix, prefix.with_file_name(".removing-game-1111")).unwrap();
        fs::remove_file(temp.path().join("config/environments/game-1111.json")).unwrap();

        uninstalls.finish_interrupted().unwrap();
        assert!(uninstalls.pending().unwrap()[GAME].open().is_some());
        let settings = mygs_runners::game_settings(&uninstalls.settings, GAME).unwrap();
        assert_eq!(settings.environment_id, None, "a new install plays");
        // A part of the saves is no progress to upload (`never`): the player decides.
        let (entry, done) = uninstalls
            .answer(GAME, Choice::Upload, &never)
            .unwrap()
            .unwrap();
        assert_eq!(done, Done::UploadFailed);
        assert_eq!(entry.open(), Some(Question::NoCloud));
        let (_, done) = uninstalls
            .answer(GAME, Choice::Keep, &never)
            .unwrap()
            .unwrap();
        let Done::Kept(kept) = done else {
            panic!("{done:?}")
        };
        assert!(kept.join("Saved Games/g/save.dat").is_file());
        assert!(uninstalls.pending().unwrap().is_empty());
        assert!(!prefix.with_file_name(".removing-game-1111").exists());
    }

    #[test]
    fn an_answer_after_a_refused_removal_tries_it_again() {
        use std::os::unix::fs::PermissionsExt;
        // Without an answer yet, and with one given while the store's job ran.
        for early in [None, Some(Choice::Delete)] {
            let (_temp, uninstalls, prefix) = fixture();
            let user = prefix.join("drive_c/users/steamuser");
            let mode = |mode| {
                fs::set_permissions(&user, fs::Permissions::from_mode(mode)).unwrap();
            };
            let entry = || uninstalls.pending().unwrap()[GAME].clone();
            uninstalls
                .begin(GAME, pending(Some(Question::NoCloud)))
                .unwrap();
            if let Some(choice) = early {
                let (_, done) = uninstalls.answer(GAME, choice, &never).unwrap().unwrap();
                assert_eq!(done, Done::Waiting);
                assert!(entry().open().is_none());
            }
            mode(0o000);
            // Root reads it anyway.
            if fs::read_dir(&user).is_ok() {
                mode(0o700);
                continue;
            }
            let (_, _, done) = uninstalls.job_ended("j1", true, &never).unwrap().unwrap();
            assert_eq!(done, Done::Refused(Refusal::Unreadable));
            assert!(entry().open().is_some(), "the question is open again");
            // Never "waiting": the job is over.
            let (_, done) = uninstalls
                .answer(GAME, Choice::Keep, &never)
                .unwrap()
                .unwrap();
            assert_eq!(done, Done::Refused(Refusal::Unreadable));
            assert!(entry().open().is_some());
            mode(0o700);
            let (_, done) = uninstalls
                .answer(GAME, Choice::Keep, &never)
                .unwrap()
                .unwrap();
            let Done::Kept(kept) = done else {
                panic!("{done:?}")
            };
            assert!(kept.join("Saved Games/g/save.dat").is_file());
            assert!(!prefix.exists() && uninstalls.pending().unwrap().is_empty());
        }
    }

    #[test]
    fn an_answer_whose_removal_stopped_half_way_can_be_given_again() {
        use std::os::unix::fs::PermissionsExt;
        for choice in [Choice::Delete, Choice::Keep] {
            let (_temp, uninstalls, prefix) = fixture();
            uninstalls
                .begin(GAME, pending(Some(Question::NoCloud)))
                .unwrap();
            uninstalls.job_ended("j1", true, &never).unwrap();
            // Empty folders are not kept, and this one cannot be emptied.
            let closed = "drive_c/users/steamuser/closed";
            let mode = |root: &std::path::Path, mode| {
                let folder = root.join(closed);
                fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
            };
            fs::create_dir_all(prefix.join(closed).join("inner")).unwrap();
            mode(&prefix, 0o500);
            let first = uninstalls.answer(GAME, choice, &never);
            // Root removes it anyway.
            if matches!(first, Ok(Some((_, Done::Refused(_))))) {
                assert!(uninstalls.pending().unwrap().contains_key(GAME));
                if !prefix.exists() {
                    let settings = mygs_runners::game_settings(&uninstalls.settings, GAME);
                    assert_eq!(
                        settings.unwrap().environment_id,
                        None,
                        "no Play looks for it"
                    );
                }
                let removing = prefix.with_file_name(".removing-game-1111");
                mode(if prefix.exists() { &prefix } else { &removing }, 0o700);
                let (_, done) = uninstalls.answer(GAME, choice, &never).unwrap().unwrap();
                match choice {
                    Choice::Keep => assert!(matches!(done, Done::Kept(_))),
                    _ => assert_eq!(done, Done::Removed),
                }
                assert!(!prefix.exists() && !removing.exists());
            }
            assert!(uninstalls.pending().unwrap().is_empty());
            assert!(uninstalls.own_environment(GAME).is_none());
        }
    }

    /// A question from before the host knew of saves outside the user folders, or older than
    /// the files: an upload the store proves says nothing of them.
    #[test]
    fn upload_first_never_removes_saves_outside_the_user_folders() {
        for ended_first in [false, true] {
            let (_temp, uninstalls, prefix) = fixture();
            uninstalls
                .begin(GAME, pending(Some(Question::NotUploaded)))
                .unwrap();
            let shared = prefix.join("drive_c/ProgramData/Hades/save.dat");
            fs::create_dir_all(shared.parent().unwrap()).unwrap();
            fs::write(&shared, b"shared").unwrap();
            let uploaded = |_: &mut Pending| None;
            let answer = || {
                let answered = uninstalls.answer(GAME, Choice::Upload, &uploaded);
                answered.unwrap().unwrap().1
            };
            let end = || {
                let ended = uninstalls.job_ended("j1", true, &uploaded);
                ended.unwrap().unwrap().2
            };
            let last = if ended_first {
                assert_eq!(end(), Done::Asked(Question::NotUploaded));
                answer()
            } else {
                assert_eq!(answer(), Done::Waiting);
                end()
            };
            assert_eq!(last, Done::UploadFailed);
            assert_eq!(fs::read(&shared).unwrap(), b"shared");
            let entry = uninstalls.pending().unwrap()[GAME].clone();
            assert_eq!(entry.open(), Some(Question::NoCloud));
        }
    }

    /// The uninstall began without a question, before the host knew of such saves or before the
    /// game wrote them.
    #[test]
    fn saves_outside_the_user_folders_are_asked_about_when_the_job_ends() {
        let (_temp, uninstalls, prefix) = fixture();
        uninstalls.begin(GAME, pending(None)).unwrap();
        let shared = prefix.join("drive_c/ProgramData/Hades/save.dat");
        fs::create_dir_all(shared.parent().unwrap()).unwrap();
        fs::write(&shared, b"shared").unwrap();
        let (_, entry, done) = uninstalls.job_ended("j1", true, &never).unwrap().unwrap();
        assert_eq!(done, Done::Asked(Question::NoCloud));
        assert_eq!(entry.open(), Some(Question::NoCloud));
        assert_eq!(fs::read(&shared).unwrap(), b"shared");
    }

    #[test]
    fn saves_a_stopped_reset_moved_are_asked_about_whatever_the_cloud_says() {
        let (temp, uninstalls, prefix) = fixture();
        let synced = || Ok(CloudState::RemoteNewer);
        assert_eq!(uninstalls.question("game-1111", synced), None);
        let users = "steamuser/AppData";
        let aside = temp.path().join("data/environments/.reset-game-1111");
        fs::create_dir_all(aside.join(users)).unwrap();
        let asked = Some(Question::NoCloud);
        assert_eq!(uninstalls.question("game-1111", synced), asked);
        fs::remove_dir_all(&aside).unwrap();
        fs::create_dir_all(prefix.join("drive_c/users/steamuser/AppData (before reset 1)"))
            .unwrap();
        assert_eq!(uninstalls.question("game-1111", synced), asked);
        // Nothing saved at all: no question, and the store is not asked.
        fs::remove_dir_all(prefix.join("drive_c")).unwrap();
        assert_eq!(uninstalls.question("game-1111", || panic!("asked")), None);
        // Only outside the user folders: asked, whatever the cloud says.
        let game = prefix.join("drive_c/ProgramData/Game");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("slot.sav"), "x").unwrap();
        assert_eq!(uninstalls.question("game-1111", synced), asked);
    }

    #[test]
    fn the_cloud_state_picks_the_question() {
        use mygs_store_contract::{StoreError, codes};
        assert_eq!(question_for(Ok(CloudState::Synced { at: None })), None);
        assert_eq!(question_for(Ok(CloudState::RemoteNewer)), None);
        assert_eq!(
            question_for(Ok(CloudState::LocalNewer)),
            Some(Question::NotUploaded)
        );
        assert_eq!(
            question_for(Ok(CloudState::NotTracked)),
            Some(Question::NoCloud)
        );
        let unsupported = StoreError::new(ErrorCategory::Unsupported, codes::UNSUPPORTED, "no");
        assert_eq!(question_for(Err(unsupported)), Some(Question::NoCloud));
        let offline = StoreError::new(ErrorCategory::Internal, codes::STORE_FAILED, "offline");
        assert_eq!(question_for(Err(offline)), Some(Question::NotUploaded));
    }

    #[test]
    fn the_games_own_environment_is_found_and_a_shared_one_is_not() {
        let (_t, uninstalls, _) = fixture();
        assert_eq!(
            uninstalls.own_environment(GAME).as_deref(),
            Some("game-1111")
        );
        // A game the owner added plays in it, or may do so.
        let local = json!({"games": [{"key": "a", "name": "Mod", "executable": "/g/mod.exe",
            "cwd": "/g", "platform": "windows", "environment_id": "game-1111"}]});
        for games in [local.to_string(), "not a list".into()] {
            fs::write(&uninstalls.local_games, games).unwrap();
            assert_eq!(uninstalls.own_environment(GAME), None);
        }
        fs::remove_file(&uninstalls.local_games).unwrap();
        assert!(uninstalls.own_environment(GAME).is_some());
        let other = "2".repeat(64);
        mygs_runners::update_game_settings(&uninstalls.settings, &other, |s| {
            s.environment_id = Some("game-1111".into());
            Ok(())
        })
        .unwrap();
        assert_eq!(uninstalls.own_environment(GAME), None);
    }

    #[test]
    fn saves_in_the_cloud_go_with_the_whole_environment_when_the_job_ends() {
        let (_t, uninstalls, prefix) = fixture();
        uninstalls.begin(GAME, pending(None)).unwrap();
        let (_, _, done) = uninstalls.job_ended("j1", true, &never).unwrap().unwrap();
        assert_eq!(done, Done::Removed);
        assert!(!prefix.exists());
        assert!(uninstalls.pending().unwrap().is_empty());
        let settings = mygs_runners::game_settings(&uninstalls.settings, GAME).unwrap();
        assert_eq!(settings.environment_id, None);
    }

    #[test]
    fn a_failed_job_keeps_the_environment() {
        let (_t, uninstalls, prefix) = fixture();
        uninstalls.begin(GAME, pending(None)).unwrap();
        let (_, _, done) = uninstalls.job_ended("j1", false, &never).unwrap().unwrap();
        assert_eq!(done, Done::Abandoned);
        assert!(prefix.join("system.reg").is_file());
    }

    #[test]
    fn a_question_keeps_the_saves_until_answered_and_delete_removes_them() {
        let (_t, uninstalls, prefix) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NotUploaded)))
            .unwrap();
        let (_, _, done) = uninstalls.job_ended("j1", true, &never).unwrap().unwrap();
        assert_eq!(done, Done::Asked(Question::NotUploaded));
        assert!(!prefix.join("system.reg").exists());
        assert!(
            prefix
                .join("drive_c/users/steamuser/Saved Games/g/save.dat")
                .is_file()
        );
        // The question survives a restart: it is in the journal.
        assert!(uninstalls.pending().unwrap()[GAME].removed);
        assert!(uninstalls.answer(GAME, Choice::Keep, &never).is_err());
        let (_, done) = uninstalls
            .answer(GAME, Choice::Delete, &never)
            .unwrap()
            .unwrap();
        assert_eq!(done, Done::Removed);
        assert!(!prefix.exists());
    }

    #[test]
    fn a_stop_between_the_removal_and_the_journal_is_finished_at_start() {
        // Answered before the store's job ended: the entry never said `removed`.
        let (_t, uninstalls, _) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NoCloud)))
            .unwrap();
        uninstalls.answer(GAME, Choice::Delete, &never).unwrap();
        uninstalls
            .environments
            .remove_environment("game-1111")
            .unwrap();
        uninstalls.finish_interrupted().unwrap();
        assert!(uninstalls.pending().unwrap().is_empty());
        let settings = mygs_runners::game_settings(&uninstalls.settings, GAME).unwrap();
        assert_eq!(settings.environment_id, None, "Play makes a new one");

        for answered in [false, true] {
            let (_t, uninstalls, prefix) = fixture();
            uninstalls
                .begin(GAME, pending(Some(Question::NoCloud)))
                .unwrap();
            uninstalls.job_ended("j1", true, &never).unwrap();
            // The host stopped here: the environment went, the journal still has the entry.
            uninstalls
                .environments
                .remove_environment("game-1111")
                .unwrap();
            assert!(!prefix.exists());
            if answered {
                let (_, done) = uninstalls
                    .answer(GAME, Choice::Delete, &never)
                    .unwrap()
                    .unwrap();
                assert_eq!(done, Done::Removed);
            } else {
                uninstalls.finish_interrupted().unwrap();
            }
            assert!(uninstalls.pending().unwrap().is_empty());
            let settings = mygs_runners::game_settings(&uninstalls.settings, GAME).unwrap();
            assert_eq!(settings.environment_id, None);
        }
        // A Keep that was cut off after moving the saves still says where they are.
        let (_t, uninstalls, _) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NoCloud)))
            .unwrap();
        uninstalls.job_ended("j1", true, &never).unwrap();
        let kept = uninstalls
            .environments
            .keep_saves("game-1111", GAME)
            .unwrap();
        uninstalls
            .environments
            .remove_environment("game-1111")
            .unwrap();
        let (_, done) = uninstalls
            .answer(GAME, Choice::Keep, &never)
            .unwrap()
            .unwrap();
        assert_eq!(done, Done::Kept(kept));
        // A question whose environment is there stays.
        let (_t, uninstalls, _) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NoCloud)))
            .unwrap();
        uninstalls.job_ended("j1", true, &never).unwrap();
        uninstalls.finish_interrupted().unwrap();
        assert_eq!(uninstalls.pending().unwrap().len(), 1);
    }

    #[test]
    fn both_questions_are_valid_and_follow_the_uninstall_switch() {
        for asks in [Question::NotUploaded, Question::NoCloud] {
            let page = asks.page(None).unwrap();
            assert_eq!(page.title, asks.title());
            let ids: Vec<_> = page.choices.iter().map(|c| c.id.as_str()).collect();
            for id in &ids {
                assert!(asks.allows(parse_choice(Some(&json!(id))).unwrap()), "{id}");
            }
            assert!(page.choices[0].default && ids[1] == "delete");
            let mut off = page.clone();
            let switches = question::Switches {
                install: true,
                uninstall: false,
            };
            question::for_remote(&mut off, switches);
            assert!(off.choices.iter().all(|c| c.locked));
        }
    }

    #[test]
    fn upload_first_removes_the_saves_only_after_the_upload() {
        let (_t, uninstalls, prefix) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NotUploaded)))
            .unwrap();
        uninstalls.job_ended("j1", true, &never).unwrap();
        let (_, done) = uninstalls
            .answer(GAME, Choice::Upload, &|_| Some(Question::NotUploaded))
            .unwrap()
            .unwrap();
        assert_eq!(done, Done::UploadFailed);
        assert!(prefix.join("drive_c/users/steamuser").is_dir());
        // The game is gone, so no later try could upload: the saves can be kept instead.
        let open = uninstalls.pending().unwrap()[GAME].open();
        assert_eq!(open, Some(Question::NoCloud));

        let (_t, uninstalls, prefix) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NotUploaded)))
            .unwrap();
        uninstalls.job_ended("j1", true, &never).unwrap();
        let (_, done) = uninstalls
            .answer(GAME, Choice::Upload, &|_| None)
            .unwrap()
            .unwrap();
        assert_eq!(done, Done::Removed);
        assert!(!prefix.exists());
    }

    /// The lock is free during an upload, and the Play wins: nothing goes afterwards.
    #[test]
    fn a_play_of_the_game_during_its_upload_does_not_wait_and_keeps_the_saves() {
        for answered_first in [true, false] {
            let (_t, uninstalls, prefix) = fixture();
            let data = uninstalls.journal.ancestors().nth(2).unwrap().to_path_buf();
            uninstalls
                .begin(GAME, pending(Some(Question::NotUploaded)))
                .unwrap();
            let play = |_: &mut Pending| {
                assert!(played_again(&data, GAME).unwrap());
                None
            };
            let ended = if answered_first {
                uninstalls.answer(GAME, Choice::Upload, &never).unwrap();
                uninstalls.job_ended("j1", true, &play).unwrap().is_none()
            } else {
                uninstalls.job_ended("j1", true, &never).unwrap();
                let answer = uninstalls.answer(GAME, Choice::Upload, &play);
                answer.unwrap().is_none()
            };
            assert!(ended);
            let save = prefix.join("drive_c/users/steamuser/Saved Games/g/save.dat");
            assert_eq!(fs::read(save).unwrap(), b"save");
            assert!(uninstalls.pending().unwrap().is_empty());
        }
    }

    #[test]
    fn a_host_that_stops_during_an_upload_asks_again_and_keeps_the_saves() {
        let (_t, uninstalls, prefix) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NotUploaded)))
            .unwrap();
        uninstalls.job_ended("j1", true, &never).unwrap();
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = uninstalls.answer(GAME, Choice::Upload, &|_| panic!("the host stops"));
        }));
        assert!(stopped.is_err());
        // No question meanwhile: its answer is being carried out.
        assert_eq!(uninstalls.pending().unwrap()[GAME].open(), None);
        uninstalls.finish_interrupted().unwrap();
        let open = uninstalls.pending().unwrap()[GAME].open();
        assert_eq!(open, Some(Question::NotUploaded));
        assert!(
            prefix
                .join("drive_c/users/steamuser/Saved Games/g/save.dat")
                .is_file()
        );
    }

    /// What an upload before the store's job changes, with and without an answer meanwhile.
    #[test]
    fn an_upload_before_the_removal_ends_or_changes_the_question_and_loses_no_answer() {
        let begun = |choice| {
            let (temp, uninstalls, prefix) = fixture();
            let asked = pending(Some(Question::NotUploaded));
            uninstalls.begin(GAME, asked).unwrap();
            if let Some(choice) = choice {
                uninstalls.answer(GAME, choice, &never).unwrap();
            }
            (temp, uninstalls, prefix)
        };
        // Failed: nothing changes.
        let (_t, uninstalls, _) = begun(None);
        let failed = Some(Question::NotUploaded);
        assert!(
            uninstalls
                .uploaded_before("j1", failed, false)
                .unwrap()
                .is_none()
        );
        assert_eq!(uninstalls.pending().unwrap()[GAME].open(), failed);
        // Uploaded whole: the question ends and everything goes with the job. An answer that
        // was on its way is taken.
        for answer in [None, Some(Choice::Upload), Some(Choice::Delete)] {
            for before in [true, false] {
                let (_t, uninstalls, prefix) = begun(answer.filter(|_| before));
                let (_, changed) = uninstalls
                    .uploaded_before("j1", None, false)
                    .unwrap()
                    .unwrap();
                assert_eq!(changed.open(), None);
                if let Some(answer) = answer.filter(|_| !before) {
                    let (_, done) = uninstalls.answer(GAME, answer, &never).unwrap().unwrap();
                    assert_eq!(done, Done::Waiting);
                }
                let (_, _, done) = uninstalls.job_ended("j1", true, &never).unwrap().unwrap();
                assert_eq!(done, Done::Removed);
                assert!(!prefix.exists());
            }
        }
        // Other files are left: the other question, which says so.
        let left = Some(Question::NoCloud);
        let (_t, uninstalls, prefix) = begun(None);
        uninstalls.uploaded_before("j1", left, true).unwrap();
        let entry = uninstalls.pending().unwrap()[GAME].clone();
        assert_eq!((entry.open(), entry.uploaded), (left, true));
        // "Upload first" to the question before it gets the new one.
        let (now, done) = uninstalls
            .answer(GAME, Choice::Upload, &never)
            .unwrap()
            .unwrap();
        assert_eq!((now.open(), done), (left, Done::UploadFailed));
        uninstalls.job_ended("j1", true, &never).unwrap();
        assert!(prefix.join("drive_c/users/steamuser").is_dir());
        // "Delete saves" given before it still deletes.
        let (_t, uninstalls, prefix) = begun(Some(Choice::Delete));
        uninstalls.uploaded_before("j1", left, true).unwrap();
        let (_, _, done) = uninstalls.job_ended("j1", true, &never).unwrap().unwrap();
        assert_eq!(done, Done::Removed);
        assert!(!prefix.exists());
        // Saves that appear in shared Windows folders are in no cloud.
        let (_t, uninstalls, prefix) = begun(None);
        uninstalls.uploaded_before("j1", None, false).unwrap();
        let shared = prefix.join("drive_c/ProgramData/Game");
        fs::create_dir_all(&shared).unwrap();
        fs::write(shared.join("slot.sav"), "x").unwrap();
        let (_, _, done) = uninstalls.job_ended("j1", true, &never).unwrap().unwrap();
        assert_eq!(done, Done::Asked(Question::NoCloud));
        // Another job's upload changes nothing.
        let (_t, uninstalls, _) = begun(None);
        assert!(
            uninstalls
                .uploaded_before("j2", None, false)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn an_install_or_play_ends_the_question_and_a_later_delete_removes_nothing() {
        let (_t, uninstalls, prefix) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NoCloud)))
            .unwrap();
        uninstalls.job_ended("j1", true, &never).unwrap();
        let ended = uninstalls
            .supersede(&|_, p| format!("{}:{}", p.store, p.game) == "gog:1")
            .unwrap();
        assert_eq!(ended, [GAME]);
        // Its job is over: nothing is left to stop. One that still runs is stopped until it ends.
        assert!(!uninstalls.back("j1").unwrap());
        let (_u, running, _) = fixture();
        running
            .begin(GAME, pending(Some(Question::NotUploaded)))
            .unwrap();
        assert_eq!(running.supersede(&|_, _| true).unwrap(), [GAME]);
        assert!(running.back("j1").unwrap() && !running.back("j2").unwrap());
        assert!(running.job_ended("j1", false, &never).unwrap().is_none());
        assert!(!running.back("j1").unwrap());
        assert!(
            uninstalls
                .answer(GAME, Choice::Delete, &never)
                .unwrap()
                .is_none()
        );
        let save = prefix.join("drive_c/users/steamuser/Saved Games/g/save.dat");
        assert_eq!(fs::read(save).unwrap(), b"save");
        assert!(uninstalls.environments.record("game-1111").is_ok());

        // A Play that acquires the environment ends it the same way.
        let data = uninstalls
            .journal
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        uninstalls
            .begin(GAME, pending(Some(Question::NotUploaded)))
            .unwrap();
        assert!(played_again(&data, GAME).unwrap());
        assert!(!played_again(&data, GAME).unwrap());
        assert!(
            uninstalls
                .answer(GAME, Choice::Delete, &never)
                .unwrap()
                .is_none()
        );
        assert!(prefix.exists());
    }

    #[test]
    fn upload_first_keeps_the_saves_when_the_store_does_not_track_them() {
        // Untracked from the start, and only once the upload was tried.
        for before in [CloudState::NotTracked, CloudState::LocalNewer] {
            let (_t, uninstalls, prefix) = fixture();
            uninstalls
                .begin(GAME, pending(Some(Question::NotUploaded)))
                .unwrap();
            uninstalls.job_ended("j1", true, &never).unwrap();
            let upload = |_: &mut Pending| {
                let cloud = |request| {
                    Ok(match request {
                        CloudRequest::State => before.clone(),
                        _ => CloudState::NotTracked,
                    })
                };
                let (left, uploaded) = upload_through(&cloud, true);
                assert!(!uploaded, "nothing was uploaded");
                left
            };
            let (_, done) = uninstalls
                .answer(GAME, Choice::Upload, &upload)
                .unwrap()
                .unwrap();
            assert_eq!(done, Done::UploadFailed);
            let save = prefix.join("drive_c/users/steamuser/Saved Games/g/save.dat");
            assert_eq!(fs::read(save).unwrap(), b"save");
            let open = uninstalls.pending().unwrap()[GAME].open();
            assert_eq!(open, Some(Question::NoCloud));
            let (_, done) = uninstalls
                .answer(GAME, Choice::Keep, &never)
                .unwrap()
                .unwrap();
            assert!(matches!(done, Done::Kept(_)));
        }
        let still_local = upload_through(&|_| Ok(CloudState::LocalNewer), true);
        assert_eq!(still_local, (Some(Question::NotUploaded), false));
        let newer_there = upload_through(&|_| Ok(CloudState::RemoteNewer), true);
        assert_eq!(newer_there, (None, false));
        // The cloud changed meanwhile: this host's progress did not go.
        let states = std::cell::RefCell::new(vec![
            CloudState::NotTracked,
            CloudState::RemoteNewer,
            CloudState::LocalNewer,
        ]);
        let changed = upload_through(&|_| Ok(states.borrow_mut().pop().unwrap()), true);
        assert_eq!(changed, (Some(Question::NoCloud), false));

        // The upload says it is done; what the store can prove then decides.
        for (proven, confirms, left) in [
            (CloudState::Synced { at: Some(1) }, true, (None, false)),
            (
                CloudState::NotTracked,
                true,
                (Some(Question::NoCloud), true),
            ),
            (
                CloudState::NotTracked,
                false,
                (Some(Question::NoCloud), false),
            ),
        ] {
            let uploads = std::cell::Cell::new(0);
            let cloud = |request| {
                Ok(match request {
                    CloudRequest::State if uploads.get() == 0 => CloudState::LocalNewer,
                    CloudRequest::State => proven.clone(),
                    _ => {
                        uploads.set(uploads.get() + 1);
                        CloudState::Synced { at: None }
                    }
                })
            };
            assert_eq!(upload_through(&cloud, confirms), left);
            assert_eq!(uploads.get(), 1);
        }
    }

    #[test]
    fn after_a_confirmed_upload_the_question_says_so_also_after_a_restart() {
        let (_t, uninstalls, _) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NotUploaded)))
            .unwrap();
        uninstalls.job_ended("j1", true, &never).unwrap();
        let upload = |pending: &mut Pending| {
            pending.uploaded = true;
            Some(Question::NoCloud)
        };
        uninstalls.answer(GAME, Choice::Upload, &upload).unwrap();
        // The journal, as a restarted host reads it.
        let entry = &uninstalls.pending().unwrap()[GAME];
        let asked = new_record(GAME, entry, entry.open().unwrap(), true).unwrap();
        let line = "Your progress is uploaded. Other files here are not.";
        assert_eq!(asked.question.body.as_deref(), Some(line));
        let mut arabic = asked.question.clone();
        question::localize(&mut arabic, mygs_page::i18n::locale(Some("ar")));
        assert!(arabic.body.is_some_and(|body| body != line));
        assert_eq!(asked.question.choices[0].id, "keep");
        assert!(asked.question.choices[0].default);
        for plain in [Question::NoCloud, Question::NotUploaded] {
            assert_eq!(plain.page(None).unwrap().body, None);
        }
    }

    /// Asserts inside the upload: a wait there would never end.
    #[test]
    fn another_games_play_does_not_wait_for_an_upload() {
        let (_t, uninstalls, _) = fixture();
        let data = uninstalls.journal.ancestors().nth(2).unwrap().to_path_buf();
        uninstalls
            .begin(GAME, pending(Some(Question::NotUploaded)))
            .unwrap();
        uninstalls.job_ended("j1", true, &never).unwrap();
        let asked = std::cell::Cell::new(false);
        let upload = |_: &mut Pending| {
            assert!(!played_again(&data, &"bb".repeat(32)).unwrap());
            assert_eq!(uninstalls.pending().unwrap().len(), 1);
            asked.set(true);
            None
        };
        uninstalls.answer(GAME, Choice::Upload, &upload).unwrap();
        assert!(asked.get());
    }

    #[test]
    fn two_writers_through_the_lock_lose_no_entry() {
        let (_t, uninstalls, _) = fixture();
        let journal = uninstalls.journal.clone();
        let writer = |first: u8| {
            let journal = journal.clone();
            std::thread::spawn(move || {
                // Each writer has its own handle, as the daemon and a launch process do.
                let own = Uninstalls {
                    environments: EnvironmentStore::new(PathBuf::new(), PathBuf::new()),
                    settings: PathBuf::new(),
                    local_games: PathBuf::new(),
                    journal,
                };
                for n in 0..40u8 {
                    let game = format!("{first:02x}{n:02x}").repeat(16);
                    own.begin(&game, pending(None)).unwrap();
                    if n % 2 == 0 {
                        assert_eq!(own.supersede(&|g, _| g == game).unwrap(), [game]);
                    }
                }
            })
        };
        let (a, b) = (writer(0xaa), writer(0xbb));
        a.join().unwrap();
        b.join().unwrap();
        assert_eq!(uninstalls.pending().unwrap().len(), 40);
    }

    #[test]
    fn an_answer_before_the_job_ends_waits_for_it() {
        let (_t, uninstalls, prefix) = fixture();
        uninstalls
            .begin(GAME, pending(Some(Question::NoCloud)))
            .unwrap();
        let (_, done) = uninstalls
            .answer(GAME, Choice::Keep, &never)
            .unwrap()
            .unwrap();
        assert_eq!(done, Done::Waiting);
        assert!(prefix.join("system.reg").is_file());
        let (_, _, done) = uninstalls.job_ended("j1", true, &never).unwrap().unwrap();
        let Done::Kept(kept) = done else {
            panic!("{done:?}")
        };
        assert!(kept.join("Saved Games/g/save.dat").is_file());
        assert!(!prefix.exists());
    }

    #[test]
    fn a_journal_without_devices_still_reads_and_a_local_entry_writes_no_device() {
        let (_t, uninstalls, _) = fixture();
        fs::create_dir_all(uninstalls.journal.parent().unwrap()).unwrap();
        let old = json!({"version": 1, "games": {GAME: {"title": "Hades", "store": "gog",
            "game": "1", "job": "j1", "environment": "game-1111", "question": "no_cloud"}}});
        jobs::persist(&uninstalls.journal, &old).unwrap();
        assert_eq!(
            uninstalls.pending().unwrap()[GAME],
            pending(Some(Question::NoCloud))
        );
        uninstalls
            .begin(GAME, pending(Some(Question::NoCloud)))
            .unwrap();
        assert!(
            !fs::read_to_string(&uninstalls.journal)
                .unwrap()
                .contains("device")
        );
    }
}
