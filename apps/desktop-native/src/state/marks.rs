//! Favourite and hidden marks (port of `lib/marks.ts` and the wire side of
//! `lib/state/marksSync.ts`): this device's keys, the changes a host has not
//! confirmed, and the host's word on its own games.
use super::titles::{Game, Mark};
use serde_json::{Value, json};

/// A stored list of game keys: strings only, each once. Anything else reads as none.
pub fn keys(value: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for key in value.as_array().into_iter().flatten() {
        if let Some(key) = key.as_str().filter(|k| !k.is_empty())
            && !out.iter().any(|k| k == key)
        {
            out.push(key.to_owned());
        }
    }
    out
}

/// Stored pending marks: well-formed ones only, the last for each game and mark.
pub fn pending_marks(value: &Value) -> Vec<Pending> {
    let mut out: Vec<Pending> = Vec::new();
    for entry in value.as_array().into_iter().flatten() {
        let mark = match entry["mark"].as_str() {
            Some("favorite") => Mark::Favorite,
            Some("hidden") => Mark::Hidden,
            _ => continue,
        };
        let (Some(key), Some(on)) = (entry["key"].as_str(), entry["on"].as_bool()) else {
            continue;
        };
        if !key.contains(':') {
            continue;
        }
        out.retain(|p| !(p.key == key && p.mark == mark));
        out.push(Pending {
            key: key.to_owned(),
            mark,
            on,
        });
    }
    out
}

/// `hostMarks`: `list` with the keys of `host_id` replaced by what its games say; a key in
/// `held` (a change the host has not confirmed) stays as this device has it.
pub fn host_marks(
    list: &[String],
    host_id: &str,
    games: &[&Game],
    mark: Mark,
    held: &[&str],
) -> Vec<String> {
    let prefix = format!("{host_id}:");
    let marked: Vec<String> = games
        .iter()
        .filter(|g| g.mark(mark) == Some(true))
        .map(|g| g.key())
        .collect();
    let mut next: Vec<String> = list
        .iter()
        .filter(|k| !k.starts_with(&prefix) || marked.contains(k) || held.contains(&k.as_str()))
        .cloned()
        .collect();
    for key in marked {
        if !next.contains(&key) && !held.contains(&key.as_str()) {
            next.push(key);
        }
    }
    next
}

pub fn pending_json(pending: &[Pending]) -> Value {
    pending
        .iter()
        .map(|p| json!({"key": p.key, "mark": p.mark.field(), "on": p.on}))
        .collect()
}

/// A change of a mark this device asks a host for: `PUT /mygs/v1/games/<id>/marks`.
#[derive(Clone, Debug, PartialEq)]
pub struct MarkPut {
    pub host_id: String,
    pub game_id: String,
    pub mark: Mark,
    pub on: bool,
}

impl MarkPut {
    /// The bridge call that sends it, as the web app's `feature(game, path, "PUT", body)`.
    pub fn call(&self) -> (&'static str, Value) {
        (
            "feature",
            json!({
                "hostId": self.host_id,
                "method": "PUT",
                "path": format!("/mygs/v1/games/{}/marks", self.game_id),
                "body": {self.mark.field(): self.on},
            }),
        )
    }
}

/// A mark change a host has not confirmed (`PendingMark`): this device's word stands until
/// it does.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub key: String,
    pub mark: Mark,
    pub on: bool,
}

/// What a change asks of the bridge: settings to save (`settings.save`, one partial each)
/// and marks to send to hosts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Effects {
    pub saves: Vec<Value>,
    pub puts: Vec<MarkPut>,
}
