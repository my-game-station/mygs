//! Choosing the file or folder a game on this host waits for (`game.input.set`).
use super::*;
use crate::i18n::{Language, t};
use crate::state::notices::without_paths;

/// Why the host refused a choice or a setup.
#[derive(Debug)]
pub struct Refused {
    /// A catalogue key or the host's own words.
    pub words: String,
    /// The game's setup options resolve it.
    pub options: bool,
}

/// The missing input, when it can be chosen here: only this host's own copy.
pub fn missing_input(game: &Game) -> Option<&Value> {
    let input = &game.raw["needs_input"];
    (game.host_id == "local"
        && game.online
        && game.raw["install_state"] == "needs_input"
        && input["id"].is_string())
    .then_some(input)
}

/// `game.build`'s action for this host's own copy: its first setup, or a new one after an
/// update or another input made the last one stale.
pub fn setup_action(game: &Game) -> Option<&'static str> {
    if game.host_id != "local" || !game.online {
        return None;
    }
    match game.raw["install_state"].as_str() {
        Some("not_built") => Some("build"),
        Some("stale") => Some("rebuild"),
        _ => None,
    }
}

/// The input a failed setup named as refused.
fn rejected_input(job: &Job) -> Option<&str> {
    job.last_error_input
        .as_deref()
        .filter(|_| job.last_error_code.as_deref() == Some("input-invalid"))
}

/// The inputs Choose is for: the missing one; after a failed setup the one it refused, else
/// every input the library lists (a kept path can still be the wrong file).
pub fn inputs_to_choose(game: &Game, job: Option<&Job>) -> Vec<Value> {
    if let Some(input) = missing_input(game) {
        return vec![input.clone()];
    }
    let Some(job) = job
        .filter(|j| setup_action(game).is_some() && downloads::is_setup(j) && j.state == "failed")
    else {
        return vec![];
    };
    // A host before this list sends none.
    let listed = game.raw["inputs"].as_array().cloned().unwrap_or_default();
    match rejected_input(job) {
        Some(id) => vec![
            listed
                .into_iter()
                .find(|input| input["id"] == id)
                .unwrap_or_else(|| json!({"id": id, "kind": "any"})),
        ],
        None => listed,
    }
}

/// The host kept the chosen path; any other state means it did not.
pub fn kept(reply: &Value) -> bool {
    matches!(reply["state"]["state"].as_str(), Some("ok" | "unsupported"))
}

/// The page of a game on this host.
pub fn read_page(game: &str) -> Request {
    request(
        Then::Source(format!("local:{game}")),
        "page.get",
        json!({"hostId": "local", "game": game}),
    )
}

/// The host's own words for the refusals it words for the owner, never with a path in them;
/// the generic line for every other.
fn refusal_words(error: &Value) -> String {
    let own = match error["code"].as_str() {
        Some("input-wrong-type") => "game.inputWrongType",
        Some(
            "input-wrong-copy"
            | "input-not-nup"
            | "input-unreadable"
            | "recomp-required-option"
            | "recomp-no-linux-build"
            | "value-invalid"
            | "storage"
            | "storage-full",
        ) => without_paths(error["message"].as_str().unwrap_or_default()),
        _ => "",
    };
    if own.is_empty() {
        "join.refused.failed".into()
    } else {
        own.into()
    }
}

impl GamePage {
    /// The job the game's page shows: a listed download, or this host's setup while it runs,
    /// or failed while the game still waits for it and no input was chosen again since.
    pub fn shows_job(&self, game: &Game, job: &Job) -> bool {
        if game.host_id != "local" || !downloads::is_setup(job) {
            return downloads::job_category(job) == "downloads";
        }
        !job.finished()
            || job.state == "failed"
                && setup_action(game).is_some()
                && !self.settled_jobs.contains(&job.id)
    }

    /// Opens the picker for `input`; `kind` is `file` or `folder`.
    pub fn choose_input(
        &mut self,
        game: &Game,
        input: &Value,
        kind: &str,
        language: Language,
    ) -> Vec<Request> {
        if self.choosing {
            return vec![];
        }
        self.choosing = true;
        self.refused.remove(&game.key());
        let payload = if kind == "folder" {
            json!({"mode": "folder"})
        } else {
            json!({"mode": "open", "extensions": input["extensions"],
                   "allFiles": t(language, "game.allFiles")})
        };
        let id = input["id"].as_str().unwrap_or_default().to_owned();
        vec![request(
            Then::InputPicked(game.id.clone(), id),
            "app.pick-file",
            payload,
        )]
    }

    pub(super) fn input_picked(
        &mut self,
        game: String,
        input: &str,
        result: Result<Value, Value>,
    ) -> Vec<Request> {
        match result {
            Ok(reply) if reply["path"].is_string() => vec![request(
                Then::InputSet(game.clone()),
                "game.input.set",
                json!({"game": game, "input": input, "path": reply["path"]}),
            )],
            // Cancelled.
            Ok(_) => {
                self.choosing = false;
                vec![]
            }
            Err(error) => self.input_set(game, Err(error)),
        }
    }

    pub(super) fn input_set(&mut self, game: String, result: Result<Value, Value>) -> Vec<Request> {
        self.choosing = false;
        let error = match result {
            Ok(reply) if kept(&reply) => return vec![read_page(&game)],
            // Not kept: the check's own line says why.
            Ok(reply) => json!({"code": "input-wrong-copy", "message": reply["state"]["message"]}),
            Err(error) => error,
        };
        self.refuse(&game, &error);
        vec![]
    }

    /// Starts the game's setup on this host (`game.build`); the job is the host's.
    pub fn set_up(&mut self, game: &Game) -> Vec<Request> {
        let Some(action) = setup_action(game).filter(|_| !self.choosing) else {
            return vec![];
        };
        self.choosing = true;
        self.refused.remove(&game.key());
        vec![request(
            Then::SetupAsked(game.id.clone()),
            "game.build",
            json!({"game": game.id, "action": action}),
        )]
    }

    pub(super) fn setup_asked(&mut self, game: &str, result: Result<Value, Value>) {
        self.choosing = false;
        // Already running: the page shows that job.
        if let Err(error) = result
            && error["code"] != "job-active"
        {
            self.refuse(game, &error);
        }
    }

    fn refuse(&mut self, game: &str, error: &Value) {
        let refused = Refused {
            words: refusal_words(error),
            options: error["code"] == "recomp-required-option",
        };
        self.refused.insert(format!("local:{game}"), refused);
    }

    /// Setup, Choose after a failed one, and the way to the setup options, for a game that
    /// waits for its setup.
    pub(super) fn setup_row(&self, game: &Game, job: Option<&Job>) -> Vec<Hero> {
        let Some(action) = setup_action(game) else {
            return vec![];
        };
        let mut row = vec![];
        row.push(Hero::Setup(action));
        if !inputs_to_choose(game, job).is_empty() {
            // A refused input is chosen again before another setup makes sense.
            let first = job.is_some_and(|j| rejected_input(j).is_some());
            row.insert(usize::from(!first), Hero::Choose);
        }
        if self.refused.get(&game.key()).is_some_and(|r| r.options) {
            row.push(Hero::SetupOptions);
        }
        row
    }
}
