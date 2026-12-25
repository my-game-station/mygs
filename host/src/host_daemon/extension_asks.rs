//! Questions an extension asks (feature `asks`, STANDARD.md 5.4). An extension never asks
//! on its own: MyGS asks it for a question at two moments, after a game's build, download or
//! import and before every Play. It answers `{}` when there is nothing to ask. An answer goes
//! back to it, and may lead to one of the game's own job buttons or to one more question.
//!
//! The adapter's text is not trusted: a question that names a path stays on this host.
use super::asks::{AskRefusal, Finish, Moment, NewRecord, Record, State, Subject};
use super::extension_jobs::{Cause, submit_job};
use super::{Shared, ask_control, blocking};
use crate::host_library::{PageOf, Viewer};
use anyhow::{Result, anyhow, ensure};
use mygs_downloads::{JobKind, JobRecord};
use mygs_extension::adapter::TimedOut;
use mygs_extension::protocol::ASKS;
use mygs_page::Reach;
use mygs_page::question::{self, Question};
use mygs_store_contract::codes;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The whole of `ask.launch`: Play never waits longer. An answer's call has as long.
pub(super) const PATIENCE: Duration = Duration::from_secs(5);
/// Kept of that to put a stuck adapter right, before the launch needs it.
const REPAIR: Duration = Duration::from_secs(1);
/// Then it closes unanswered, and the next Play asks again.
const LASTS: u64 = 24 * 60 * 60 * 1000;
/// Questions that may follow the first.
const FOLLOW_UPS: u8 = 4;

fn names_path(value: &Value) -> bool {
    match value {
        Value::String(text) => super::device_notifications::has_path(text),
        Value::Array(all) => all.iter().any(names_path),
        Value::Object(all) => all.values().any(names_path),
        _ => false,
    }
}

fn from_adapter(ext: &str, value: &Value) -> Result<Question> {
    let mut question: Question = serde_json::from_value(value.clone())?;
    if names_path(value) {
        question.reach = Reach::Host;
        mygs_library::log::line(
            "asks",
            &format!("a question of {ext} names a path and stays on this host"),
        );
    }
    question::sanitize(question)
}

/// The unfinished job of the game, whoever started it: the accepted download, or the button on
/// the game's page. The adapter cannot know of one the host stopped.
fn working(shared: &Shared, ext: &str, game: &str) -> bool {
    shared.stores.registry().list().iter().any(|job| {
        job.kind == JobKind::Extension
            && job.store == ext
            && !job.phase.finished()
            && job.extension.as_ref().and_then(|e| e.game.as_deref()) == Some(game)
    })
}

/// Whether the question `ask` (none: a new one) about `game` is over: its extension is gone or
/// off, a job of the game runs, or an answer to it started a job before the host stopped.
pub(super) fn over(shared: &Shared, ext: &str, game: &str, ask: Option<&str>) -> bool {
    let folder = shared.options.library.extensions.join(ext);
    !folder.join(".current").is_file()
        || folder.join(".disabled").exists()
        || working(shared, ext, game)
        || ask.is_some_and(|ask| {
            let jobs = shared.stores.registry().list();
            jobs.iter().any(|job| job.payload["ask"] == ask)
        })
}

/// Asks the extension of `game` for its question at `moment` and posts it. `None`: nothing to
/// ask, or the extension could not say. A failure never stops what comes next.
pub(super) async fn describe(
    shared: &Arc<Shared>,
    game: &str,
    moment: Moment,
    origin: Option<String>,
    locale: &str,
) -> Option<Record> {
    // Counted from here: the first request of a host waits for its library too.
    let until = Instant::now() + PATIENCE - REPAIR;
    let target = shared.library.target(PageOf::Game(game)).await.ok()?;
    if target.disabled || working(shared, &target.ext, game) {
        return None;
    }
    let _hold = target.supervisor.hold();
    let asked = async {
        if !target.supervisor.hello().await?.has(ASKS) {
            return Ok(None);
        }
        let params = json!({"moment": moment, "game": target.game, "locale": locale});
        let left = until.saturating_duration_since(Instant::now());
        // A slow start leaves the adapter too little time: that is no stuck adapter.
        ensure!(left >= REPAIR, "no time left to ask");
        let reply = target
            .supervisor
            .call_within("ask.describe", params, Some(left))
            .await?;
        match &reply["question"] {
            Value::Null => Ok(None),
            question => from_adapter(&target.ext, question).map(Some),
        }
    };
    let question = match asked.await {
        Ok(Some(question)) => question,
        // What it asked before is settled, or its reason is gone.
        Ok(None) => {
            let (shared, ext, game) = (shared.clone(), target.ext.clone(), game.to_owned());
            blocking(move || ask_control::end_extension(&shared, &ext, &game)).await;
            return None;
        }
        Err(error) => {
            ask_control::log(&format!("{} asked nothing", target.ext), &error);
            target.supervisor.forgive(error.is::<TimedOut>()).await;
            return None;
        }
    };
    let new = NewRecord {
        subject: Subject::Extension {
            ext: target.ext.clone(),
            game: game.to_owned(),
            moment,
            depth: 0,
        },
        origin,
        approval: false,
        background: moment == Moment::AfterInstall,
        game: Some(game.to_owned()),
        game_title: Some(target.title.clone()),
        question,
        expires: Some(ask_control::now() + LASTS),
    };
    let shared = shared.clone();
    match blocking(move || ask_control::post(&shared, new)).await {
        // One that is being answered elsewhere is not asked here.
        Ok(record) => (record.state == State::Open).then_some(record),
        Err(AskRefusal::Storage(error)) => {
            ask_control::log("extension question not stored", &error);
            None
        }
        Err(_) => None,
    }
}

/// A job completed: after a game's build, download or import its extension may ask.
pub(super) fn after_job(shared: &Arc<Shared>, record: &JobRecord) {
    let Some(job) = record.extension.as_ref() else {
        return;
    };
    if let Some(game) = job.game.clone()
        && matches!(job.item.as_str(), "build" | "download" | "import")
    {
        let shared = shared.clone();
        tokio::spawn(async move {
            describe(&shared, &game, Moment::AfterInstall, None, "en").await;
        });
    }
}

/// An answer to an extension's question, and who gave it.
pub(super) struct Given<'a> {
    pub choice: &'a str,
    pub values: &'a BTreeMap<String, Value>,
    /// The paired device; `None` is this host's owner.
    pub device: Option<&'a str>,
    pub locale: &'a str,
}

pub(super) async fn effect(
    shared: &Arc<Shared>,
    record: &Record,
    given: Given<'_>,
) -> Result<(Finish, Value)> {
    let Subject::Extension {
        ext,
        game,
        moment,
        depth,
    } = &record.subject
    else {
        anyhow::bail!("Not an extension's question");
    };
    let of = PageOf::Game(game);
    let answered = json!({"done": "answered"});
    let Ok(target) = shared.library.target(of).await else {
        // Its extension does not list the game any more: nobody is left to tell.
        return Ok((Finish::Done, answered));
    };
    ensure!(
        target.ext == *ext && !target.disabled,
        "The extension is gone"
    );
    let _hold = target.supervisor.hold();
    let params = json!({
        "question": record.question.id,
        "choice": given.choice,
        "values": given.values,
        "moment": moment,
        "game": target.game,
        "locale": given.locale,
    });
    let reply = target
        .supervisor
        .call_within("ask.answer", params, Some(PATIENCE))
        .await?;
    if !reply["question"].is_null() {
        if *depth >= FOLLOW_UPS {
            mygs_library::log::line("asks", &format!("{ext} asks too many questions in a row"));
            return Ok((Finish::Done, answered));
        }
        let next = from_adapter(ext, &reply["question"])?;
        return Ok((Finish::Next(Box::new(next)), answered));
    }
    let Some(item) = reply["job"].as_str() else {
        return Ok((Finish::Done, answered));
    };
    let choice = record
        .question
        .choices
        .iter()
        .find(|c| c.id == given.choice);
    ensure!(
        choice.is_some_and(|c| c.starts_job),
        "{ext} starts a job from a choice that does not say so"
    );
    let owner = {
        let profile = shared.options.profile.clone();
        blocking(move || super::local::local_identity(&profile)).await
    };
    let owner = owner.map_err(|error| anyhow!("no local identity: {error}"))?;
    let viewer = Viewer {
        client: given.device.unwrap_or(&owner),
        paired: given.device.is_some(),
    };
    let cause = Cause::Answered(&record.id);
    match submit_job(shared, of, viewer, item, None, None, cause).await {
        Ok((job, _)) => Ok((Finish::Done, json!({"done": "job", "job": job.id}))),
        // The button on the game's page was quicker.
        Err(refused) if refused.code == codes::JOB_ACTIVE => Ok((Finish::Done, answered)),
        Err(refused) => Err(anyhow!("job {item}: {}: {}", refused.code, refused.message)),
    }
}

/// An extension that sends its answers in the wrong order.
#[cfg(test)]
pub(super) fn samples() -> Vec<Question> {
    let sent = json!({"id": "q", "title": "Go?", "choices": [
        {"id": "wipe", "label": "Wipe", "role": "danger"}, {"id": "yes", "label": "Yes"},
        {"id": "no", "label": "No", "role": "safe", "default": true}]});
    vec![from_adapter("sample", &sent).unwrap()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_with_a_path_stays_on_the_host() {
        let question = |text: &str| {
            let question = json!({"id": "q", "title": "Go?", "choices": [
                {"id": "no", "label": "No", "default": true},
                {"id": "yes", "label": "Yes", "translations": {"ar": {"label": text}}}]});
            from_adapter("sample", &question).unwrap().reach
        };
        assert_eq!(question("Yes"), Reach::Anywhere);
        assert_eq!(question("Use /home/x"), Reach::Host);
        assert_eq!(question("Use ~/Games"), Reach::Host);
        assert_eq!(question("Open file:///home/x"), Reach::Host);
        assert_eq!(question(r"Use Z:\home\x"), Reach::Host);
        assert_eq!(question("See https://example.com"), Reach::Anywhere);
    }
}
