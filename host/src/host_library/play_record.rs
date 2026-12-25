//! `<data>/mygs/play-record.json`: the owner's record of play on this host. Every session a game ran through MyGS (local play and streams to other devices), its
//! length, the device that played it and the host that ran it; the total play time; when the
//! game last started; a rating (1 to 5, or none); a status with its history; and screenshots,
//! kept under `<data>/mygs/screenshots/<game>/<id>.png`.
//!
//! The open session's heartbeat is written every minute while it runs. A host that crashes or
//! is killed keeps that session: on the next start it is closed at its last heartbeat, so no
//! session is lost and none is open-ended or negative.
//!
//! The record took over `last_played` from `game-marks.json` (`marks.rs`). The first load
//! copies it across once (`marks_migrated`); the marks file itself is left as it is.
//!
//! Steam's own reported play time (`mygs_store_steam::playtime`, read at each library scan)
//! is imported once per game, before MyGS counted any session of it, into `seeded_secs`, and
//! counts in the total. A game with sessions already is never
//! seeded, so time Steam counted while MyGS ran the game is never counted twice.
use super::files::hex64;
use super::{GameRequest, InProcessLibrary, Reply};
use mygs_store_contract::{ErrorCategory, StoreError, codes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

const VERSION: u32 = 1;
// shortcut: every session is kept, so a file grows about 100 bytes a session; trim the
// oldest sessions into a per-game sum if a record ever nears this.
const LIMIT: u64 = 16 * 1024 * 1024;
/// How often the open session's heartbeat is written.
pub const HEARTBEAT_SECS: u64 = 60;
/// How long after a session closed a notice of how it ended still labels it (the played
/// loop polls each second, and the notice can arrive just after).
const ENDED_BY_SECS: u64 = 5;
/// The status values, in the order the apps show them.
pub const STATUSES: [&str; 5] = ["backlog", "playing", "beaten", "completed", "dropped"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct File {
    version: u32,
    /// By `/mygs/v1` game id.
    #[serde(default)]
    games: BTreeMap<String, Game>,
    /// The session running now, written at its start and at each heartbeat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    open: Option<Open>,
    /// `last_played` was copied from `game-marks.json`.
    #[serde(default)]
    marks_migrated: bool,
    /// The first library scan has recorded its baseline without granting new-game boosts.
    #[serde(default)]
    library_observed: bool,
    /// Scan history by game id, including titles with no play record.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    library_dates: BTreeMap<String, LibraryDates>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Game {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sessions: Vec<Session>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_played: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rating: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    status_history: Vec<StatusChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    screenshots: Vec<Screenshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seeded_secs: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct LibraryDates {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    added_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installed_at: Option<u64>,
    /// The last observed install state, including baseline installs with no timestamp.
    installed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Session {
    start: u64,
    end: u64,
    /// The playing device's name; `None` for play on the host itself.
    device: Option<String>,
    /// The name of the host that ran it.
    host: String,
    /// How it ended, as a close reason id (`game-quit`, `game-crashed`, ...).
    /// Absent in sessions recorded before, or when nothing said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended_by: Option<String>,
    /// The adapter's declared exit message for that end, when it listed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended_by_message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Open {
    game: String,
    start: u64,
    heartbeat: u64,
    device: Option<String>,
    host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended_by_message: Option<String>,
}

impl Open {
    /// `at`, or the last heartbeat when several are missing before it: the machine slept.
    fn awake_until(&self, at: u64) -> u64 {
        if at.saturating_sub(self.heartbeat) > 3 * HEARTBEAT_SECS {
            self.heartbeat
        } else {
            at
        }
    }

    fn close(self, end: u64) -> (String, Session) {
        let session = Session {
            start: self.start,
            end: end.max(self.start),
            device: self.device,
            host: self.host,
            ended_by: self.ended_by,
            ended_by_message: self.ended_by_message,
        };
        (self.game, session)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct StatusChange {
    status: String,
    at: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Screenshot {
    /// 16 lowercase hex digits.
    pub id: String,
    pub at: u64,
    pub width: u32,
    pub height: u32,
}

fn invalid(message: &str) -> anyhow::Error {
    StoreError::new(ErrorCategory::Internal, codes::INVALID_REQUEST, message).into()
}

fn unusable() -> anyhow::Error {
    StoreError::new(
        ErrorCategory::Storage,
        codes::STORAGE,
        "The play record cannot be read and was left as it is.",
    )
    .into()
}

/// A screenshot id: 16 lowercase hex digits.
pub fn screenshot_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub struct PlayRecord {
    path: PathBuf,
    /// `None`: the file is there but cannot be used, and is left as it is.
    state: RwLock<Option<File>>,
    /// One writer at a time, so readers never wait behind the file write.
    writing: Mutex<()>,
}

impl PlayRecord {
    /// The record at `path`. `legacy` is the `played` map of `game-marks.json`, copied in
    /// once. A session left open (the host stopped while it ran) is closed at its heartbeat.
    /// A link, a file too large, unreadable or of another version is left as it is (logged).
    pub fn load(path: PathBuf, legacy: &BTreeMap<String, u64>) -> Self {
        let read = || -> anyhow::Result<File> {
            let meta = match path.symlink_metadata() {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(File {
                        version: VERSION,
                        ..Default::default()
                    });
                }
                meta => meta?,
            };
            anyhow::ensure!(
                meta.is_file() && meta.len() <= LIMIT,
                "not a regular file, or too large"
            );
            let file: File = serde_json::from_slice(&std::fs::read(&path)?)?;
            anyhow::ensure!(
                file.version == VERSION,
                "unsupported version {}",
                file.version
            );
            Ok(file)
        };
        let state = read()
            .inspect_err(|error| {
                let line = format!("myhost: play record left unread: {error:#}");
                mygs_library::log::line("host", &line);
            })
            .ok();
        let record = Self {
            path,
            state: RwLock::new(state),
            writing: Mutex::new(()),
        };
        let recovered = record.edit(|file| {
            let mut changed = false;
            if let Some(mut open) = file.open.take() {
                // The host stopped while it ran, unless an end was said before.
                open.ended_by.get_or_insert_with(|| "host-stopping".into());
                let heartbeat = open.heartbeat;
                let (game, session) = open.close(heartbeat);
                file.games.entry(game).or_default().sessions.push(session);
                changed = true;
            }
            if !file.marks_migrated {
                for (id, at) in legacy {
                    let game = file.games.entry(id.clone()).or_default();
                    game.last_played = game.last_played.max(Some(*at));
                }
                file.marks_migrated = true;
                changed = true;
            }
            Ok(changed)
        });
        if let Err(error) = recovered {
            let line = format!("myhost: play record not recovered: {error:#}");
            mygs_library::log::line("host", &line);
        }
        record
    }

    /// Applies `change` to a copy, and writes and keeps it when `change` says it changed.
    fn edit(&self, change: impl FnOnce(&mut File) -> anyhow::Result<bool>) -> anyhow::Result<bool> {
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.state.read().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(mut next) = current else {
            return Err(unusable());
        };
        if !change(&mut next)? {
            return Ok(false);
        }
        // The state is not locked here: the library route reads it under the library lock.
        crate::operations::jobs::persist(&self.path, &next)?;
        *self.state.write().unwrap_or_else(|e| e.into_inner()) = Some(next);
        Ok(true)
    }

    /// Holds up every write until the guard is dropped, as a stalled disk does.
    #[cfg(test)]
    pub(super) fn stall(&self) -> std::sync::MutexGuard<'_, ()> {
        self.writing.lock().unwrap()
    }

    fn read<T>(&self, look: impl FnOnce(&File) -> T) -> Option<T> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        state.as_ref().map(look)
    }

    /// `game` started at `at`, played on `device` (`None`: on this host), run by `host`.
    /// A session still open (one game per host) is closed at its heartbeat first.
    pub fn start(
        &self,
        game: &str,
        at: u64,
        device: Option<String>,
        host: &str,
    ) -> anyhow::Result<()> {
        self.edit(|file| {
            if let Some(open) = file.open.take() {
                let heartbeat = open.heartbeat;
                let (old, session) = open.close(heartbeat);
                file.games.entry(old).or_default().sessions.push(session);
            }
            let entry = file.games.entry(game.to_owned()).or_default();
            entry.last_played = entry.last_played.max(Some(at));
            file.open = Some(Open {
                game: game.to_owned(),
                start: at,
                heartbeat: at,
                device,
                host: host.to_owned(),
                ended_by: None,
                ended_by_message: None,
            });
            Ok(true)
        })
        .map(drop)
    }

    /// The open session is still running at `at`. After a sleep it goes on as a new session, so
    /// the hours asleep are not play; how it ends belongs to the last one.
    pub fn heartbeat(&self, at: u64) -> anyhow::Result<()> {
        self.edit(|file| {
            let Some(open) = file.open.as_mut().filter(|open| at > open.heartbeat) else {
                return Ok(false);
            };
            if open.awake_until(at) == at {
                open.heartbeat = at;
                return Ok(true);
            }
            let mut before = open.clone();
            (open.start, open.heartbeat) = (at, at);
            (before.ended_by, before.ended_by_message) = (None, None);
            let end = before.heartbeat;
            let (game, session) = before.close(end);
            file.games.entry(game).or_default().sessions.push(session);
            Ok(true)
        })
        .map(drop)
    }

    /// `game` ended at `at`; nothing when it has no open session.
    pub fn end(&self, game: &str, at: u64) -> anyhow::Result<()> {
        self.edit(|file| {
            let Some(open) = file.open.take_if(|open| open.game == game) else {
                return Ok(false);
            };
            let end = open.awake_until(at);
            let (game, session) = open.close(end);
            file.games.entry(game).or_default().sessions.push(session);
            Ok(true)
        })
        .map(drop)
    }

    /// How the open session of `game` ended. The first one said is kept: a close MyGS started
    /// says so before its game stops, and the game's own exit comes after. A session the
    /// played loop closed just before the notice arrived (within `ENDED_BY_SECS`) is labelled too.
    pub fn ended_by(
        &self,
        game: &str,
        reason: &str,
        message: Option<&str>,
        at: u64,
    ) -> anyhow::Result<()> {
        self.edit(|file| {
            let slot = match file.open.as_mut() {
                Some(open) if open.game == game => (&mut open.ended_by, &mut open.ended_by_message),
                _ => match file.games.get_mut(game).and_then(|g| g.sessions.last_mut()) {
                    Some(last) if last.end + ENDED_BY_SECS >= at => {
                        (&mut last.ended_by, &mut last.ended_by_message)
                    }
                    _ => return Ok(false),
                },
            };
            if slot.0.is_some() {
                return Ok(false);
            }
            *slot.0 = Some(reason.to_owned());
            *slot.1 = message.map(str::to_owned);
            Ok(true)
        })
        .map(drop)
    }

    /// When `game` last started, unix seconds.
    pub fn last_played(&self, game: &str) -> Option<u64> {
        self.read(|file| file.games.get(game).and_then(|g| g.last_played))
            .flatten()
    }

    /// The games that were played, the one that started last first.
    pub fn played(&self) -> Vec<String> {
        self.read(|file| {
            let mut games: Vec<_> = file
                .games
                .iter()
                .filter_map(|(id, game)| Some((game.last_played?, id)))
                .collect();
            games.sort_unstable_by(|a, b| b.cmp(a));
            games.into_iter().map(|(_, id)| id.clone()).collect()
        })
        .unwrap_or_default()
    }

    /// Observe installed and uninstalled entries from an assembled library scan.
    /// A missing entry can mean a signed-out store or disabled extension.
    pub(super) fn observe_library<'a>(
        &self,
        games: impl IntoIterator<Item = (&'a str, bool)>,
        now: u64,
    ) -> anyhow::Result<bool> {
        self.edit(|file| {
            let baseline = !file.library_observed;
            let mut changed = baseline;
            for (id, installed) in games {
                if let Some(dates) = file.library_dates.get_mut(id) {
                    if dates.installed != installed {
                        dates.installed_at = installed.then_some(now);
                        dates.installed = installed;
                        changed = true;
                    }
                } else {
                    let is_new = !baseline && !file.games.contains_key(id);
                    file.library_dates.insert(
                        id.to_owned(),
                        LibraryDates {
                            added_at: is_new.then_some(now),
                            installed_at: (is_new && installed).then_some(now),
                            installed,
                        },
                    );
                    changed = true;
                }
            }
            file.library_observed = true;
            Ok(changed)
        })
    }

    /// The library entry's play time, rating, status and For you score.
    pub(super) fn summarize(&self, game: &str, now: u64, score_at: u64, entry: &mut Value) {
        self.read(|file| {
            let secs = total(file, game, now);
            if secs > 0 {
                entry["play_secs"] = json!(secs);
            }
            let empty_game = Game::default();
            let empty_dates = LibraryDates::default();
            let g = file.games.get(game).unwrap_or(&empty_game);
            let dates = file.library_dates.get(game).unwrap_or(&empty_dates);
            let score = for_you(g, dates, total(file, game, score_at), score_at);
            if score > 0.0 {
                entry["for_you"] = json!(score);
            }
            if let Some(rating) = g.rating {
                entry["play_rating"] = json!(rating);
            }
            if let Some(status) = &g.status {
                entry["play_status"] = json!(status);
            }
        });
    }

    /// Sets the rating, 1 to 5; `None` clears it. Anything else is `invalid-request`.
    pub fn set_rating(&self, game: &str, rating: Option<i64>) -> anyhow::Result<bool> {
        let rating = match rating {
            None => None,
            Some(value @ 1..=5) => Some(value as u8),
            Some(_) => return Err(invalid("A rating is 1 to 5, or none.")),
        };
        self.edit(|file| {
            let entry = file.games.entry(game.to_owned()).or_default();
            let changed = entry.rating != rating;
            entry.rating = rating;
            Ok(changed)
        })
    }

    /// Sets the status (one of `STATUSES`) at `at`; a change is added to its history.
    pub fn set_status(&self, game: &str, status: &str, at: u64) -> anyhow::Result<bool> {
        if !STATUSES.contains(&status) {
            return Err(invalid("This status is not one MyGS keeps."));
        }
        self.edit(|file| {
            let entry = file.games.entry(game.to_owned()).or_default();
            if entry.status.as_deref() == Some(status) {
                return Ok(false);
            }
            entry.status = Some(status.to_owned());
            entry.status_history.push(StatusChange {
                status: status.to_owned(),
                at,
            });
            Ok(true)
        })
    }

    /// Steam's reported play time of each game as its starting figure, `(game, secs)`: once
    /// per game, and only before MyGS recorded a session of it. Returns how many were taken;
    /// one write for all of them, none when nothing is new.
    pub fn seed(&self, figures: &[(String, u64)]) -> anyhow::Result<usize> {
        let mut taken = 0;
        self.edit(|file| {
            for (game, secs) in figures {
                let running = file.open.as_ref().is_some_and(|open| &open.game == game);
                let entry = file.games.get(game);
                let played =
                    entry.is_some_and(|g| g.seeded_secs.is_some() || !g.sessions.is_empty());
                if *secs > 0 && !played && !running {
                    file.games.entry(game.clone()).or_default().seeded_secs = Some(*secs);
                    taken += 1;
                }
            }
            Ok(taken > 0)
        })?;
        Ok(taken)
    }

    /// Where screenshots are kept, one folder per game.
    pub fn screenshots(&self) -> PathBuf {
        let data = self.path.parent().unwrap_or_else(|| Path::new("."));
        data.join("screenshots")
    }

    /// A free screenshot id for a shot taken at `at_millis`.
    pub fn new_screenshot_id(&self, at_millis: u64) -> String {
        let taken = |id: &str| {
            self.read(|file| {
                file.games
                    .values()
                    .any(|g| g.screenshots.iter().any(|s| s.id == id))
            })
            .unwrap_or(false)
        };
        (at_millis..)
            .map(|n| format!("{n:016x}"))
            .find(|id| !taken(id))
            .expect("an unused id")
    }

    pub fn add_screenshot(&self, game: &str, shot: Screenshot) -> anyhow::Result<()> {
        self.edit(|file| {
            let entry = file.games.entry(game.to_owned()).or_default();
            entry.screenshots.push(shot);
            Ok(true)
        })
        .map(drop)
    }

    /// The file of screenshot `id` below `screenshots()`, when the record has it.
    pub fn screenshot_file(&self, id: &str) -> Option<String> {
        if !screenshot_id(id) {
            return None;
        }
        let game = self
            .read(|file| {
                file.games
                    .iter()
                    .find(|(_, g)| g.screenshots.iter().any(|s| s.id == id))
                    .map(|(game, _)| game.clone())
            })
            .flatten()?;
        Some(format!("{game}/{id}.png"))
    }

    /// The record of `game` at `now`: the open session counts up to `now`.
    pub fn record(&self, game: &str, now: u64) -> Option<Value> {
        self.read(|file| {
            let empty = Game::default();
            let entry = file.games.get(game).unwrap_or(&empty);
            let mut sessions: Vec<Value> = entry.sessions.iter().map(session_json).collect();
            if let Some(open) = file.open.as_ref().filter(|open| open.game == game) {
                let (_, session) = open.clone().close(now);
                sessions.push(session_json(&session));
            }
            json!({
                "game": game,
                "total_secs": total(file, game, now),
                "sessions": sessions,
                "last_played": entry.last_played,
                "rating": entry.rating,
                "status": entry.status,
                "status_history": entry.status_history,
                "screenshots": entry.screenshots,
                "seeded_secs": entry.seeded_secs,
            })
        })
    }

    /// The full list at `now`: one summary per game the record knows.
    pub fn list(&self, now: u64) -> Option<Value> {
        self.read(|file| {
            let games: Vec<Value> = file
                .games
                .iter()
                .map(|(id, g)| {
                    json!({
                        "game": id,
                        "total_secs": total(file, id, now),
                        "last_played": g.last_played,
                        "rating": g.rating,
                        "status": g.status,
                    })
                })
                .collect();
            json!({"games": games})
        })
    }
}

fn session_json(session: &Session) -> Value {
    json!({
        "start": session.start,
        "end": session.end,
        "secs": session.end - session.start,
        "device": session.device,
        "host": session.host,
        "ended_by": session.ended_by,
        "ended_by_message": session.ended_by_message,
    })
}

fn total(file: &File, game: &str, now: u64) -> u64 {
    let entry = file.games.get(game);
    let closed: u64 = entry
        .map(|g| g.sessions.iter().map(|s| s.end - s.start).sum())
        .unwrap_or(0);
    let open = file
        .open
        .as_ref()
        .filter(|open| open.game == game)
        .map_or(0, |open| now.saturating_sub(open.start));
    closed + open + entry.and_then(|g| g.seeded_secs).unwrap_or(0)
}

/// The For you score at a fixed time. Total includes Steam's imported play time.
fn for_you(game: &Game, dates: &LibraryDates, total_secs: u64, now: u64) -> f64 {
    const HOUR: f64 = 3600.0;
    const DAY: f64 = 24.0 * HOUR;
    let decay = |at, half_life| 0.5_f64.powf(now.saturating_sub(at) as f64 / (DAY * half_life));
    let recent: f64 = game
        .sessions
        .iter()
        .map(|s| (s.end.saturating_sub(s.start) as f64 / HOUR).min(4.0) * decay(s.end, 7.0))
        .sum();
    let all_time = 0.25 * (1.0 + total_secs as f64 / HOUR).log2();
    let never_played = total_secs == 0 && game.last_played.is_none() && game.sessions.is_empty();
    let new_boost = if never_played {
        dates.installed_at.map_or(0.0, |at| 1.5 * decay(at, 3.0))
            + dates.added_at.map_or(0.0, |at| decay(at, 3.0))
    } else {
        0.0
    };
    recent + all_time + new_boost
}

/// Unix seconds now.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The HTTP status of a typed refusal for a paired device.
fn refused(error: &anyhow::Error) -> Reply {
    match crate::host_daemon::errors::typed(error) {
        Some(typed) if typed.code == codes::INVALID_REQUEST => {
            Reply::error(400, codes::INVALID_REQUEST)
        }
        _ => {
            mygs_library::log::line("host", &format!("myhost: play record: {error:#}"));
            Reply::error(500, "internal")
        }
    }
}

impl InProcessLibrary {
    async fn play(&self) -> std::sync::Arc<PlayRecord> {
        self.0.lock().await.play.clone()
    }

    async fn knows(&self, game: &str) -> bool {
        self.ensure_loaded().await;
        let library = self.0.lock().await;
        library.entries.iter().any(|e| e.game_id == game)
    }

    /// Runs `work` on the record off the async threads.
    pub async fn with_play<T: Send + 'static>(
        &self,
        work: impl FnOnce(&PlayRecord) -> T + Send + 'static,
    ) -> Option<T> {
        let play = self.play().await;
        tokio::task::spawn_blocking(move || work(&play)).await.ok()
    }

    /// The running game changed: `ended` is over, `started` began, both at `at`.
    pub async fn play_changed(
        &self,
        ended: Option<String>,
        started: Option<(String, Option<String>, String)>,
        at: u64,
    ) {
        if let Some((game, _, _)) = &started {
            self.seen(game.clone()).await;
        }
        let written = self
            .with_play(move |play| {
                if let Some(game) = ended {
                    play.end(&game, at)?;
                }
                if let Some((game, device, host)) = started {
                    play.start(&game, at, device, &host)?;
                }
                anyhow::Ok(())
            })
            .await;
        if let Some(Err(error)) = written {
            mygs_library::log::line("host", &format!("myhost: play record: {error:#}"));
        }
    }

    /// How the running session of `game` ended (`PlayRecord::ended_by`).
    pub async fn play_ended_by(&self, game: String, reason: String, message: Option<String>) {
        let at = now();
        let written = self
            .with_play(move |play| play.ended_by(&game, &reason, message.as_deref(), at))
            .await;
        if let Some(Err(error)) = written {
            mygs_library::log::line("host", &format!("myhost: play record: {error:#}"));
        }
    }

    pub async fn play_heartbeat(&self, at: u64) {
        if let Some(Err(error)) = self.with_play(move |play| play.heartbeat(at)).await {
            mygs_library::log::line("host", &format!("myhost: play record: {error:#}"));
        }
    }

    /// The `/mygs/v1/play` routes for paired devices; `None` for any other path.
    pub async fn play_route(&self, req: &GameRequest<'_>) -> Option<Reply> {
        let parts: Vec<&str> = req.path.strip_prefix("/mygs/v1/play")?.split('/').collect();
        let get = req.method == "GET";
        let put = req.method == "PUT";
        let now = now();
        let reply = match parts.as_slice() {
            [""] if get => self
                .with_play(move |play| play.list(now))
                .await
                .flatten()
                .map_or_else(
                    || Reply::error(503, codes::STORAGE),
                    |v| Reply::json(200, &v),
                ),
            ["", "screenshots", id] if get => {
                let id = id.to_string();
                let read = self
                    .with_play(move |play| {
                        let file = play.screenshot_file(&id)?;
                        let limit = mss_transport::feature::MAX_FEATURE_BODY as u64;
                        super::files::read_beneath(&play.screenshots(), &file, limit)
                    })
                    .await
                    .flatten();
                match read {
                    Some(body) => Reply {
                        status: 200,
                        content_type: "image/png".into(),
                        body,
                        etag: None,
                    },
                    _ => Reply::error(404, "not-found"),
                }
            }
            ["", game] if get && hex64(game) => {
                let game = game.to_string();
                self.with_play(move |play| play.record(&game, now))
                    .await
                    .flatten()
                    .map_or_else(
                        || Reply::error(503, codes::STORAGE),
                        |v| Reply::json(200, &v),
                    )
            }
            ["", game, field @ ("status" | "rating")] if put && hex64(game) => {
                if !self.knows(game).await {
                    return Some(Reply::error(404, "unknown-game"));
                }
                let (game, field) = (game.to_string(), field.to_string());
                let body = req.body.cloned();
                let written = self
                    .with_play(move |play| write(play, &game, &field, body.as_ref(), now))
                    .await;
                match written {
                    Some(Ok(record)) => Reply::json(200, &record),
                    Some(Err(error)) => refused(&error),
                    None => Reply::error(500, "internal"),
                }
            }
            ["", ..] if !get && !put => Reply::error(405, "method-not-allowed"),
            ["", ..] => Reply::error(404, "not-found"),
            _ => return None,
        };
        Some(reply)
    }
}

/// `PUT .../status {status}` or `PUT .../rating {rating: 1..5 | null}`; answers the record.
fn write(
    play: &PlayRecord,
    game: &str,
    field: &str,
    body: Option<&Value>,
    now: u64,
) -> anyhow::Result<Value> {
    let value = body
        .and_then(Value::as_object)
        .filter(|fields| fields.len() == 1)
        .and_then(|fields| fields.get(field))
        .ok_or_else(|| invalid("The body names one value."))?;
    match (field, value) {
        ("status", Value::String(status)) => play.set_status(game, status, now)?,
        ("rating", Value::Null) => play.set_rating(game, None)?,
        ("rating", Value::Number(n)) => play.set_rating(game, Some(n.as_i64().unwrap_or(0)))?,
        _ => return Err(invalid("This value cannot be used.")),
    };
    play.record(game, now).ok_or_else(unusable)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: &str = "aa";
    const OTHER: &str = "bb";

    fn record(dir: &Path) -> PlayRecord {
        PlayRecord::load(dir.join("mygs/play-record.json"), &BTreeMap::new())
    }

    fn total_of(play: &PlayRecord, game: &str, now: u64) -> u64 {
        play.record(game, now).unwrap()["total_secs"]
            .as_u64()
            .unwrap()
    }

    #[test]
    fn a_started_then_ended_session_adds_its_length_to_the_total() {
        let dir = tempfile::tempdir().unwrap();
        let play = record(dir.path());
        play.start(GAME, 1_000, None, "GamingPc").unwrap();
        assert_eq!(
            total_of(&play, GAME, 1_030),
            30,
            "the open session counts up to now"
        );
        play.end(GAME, 1_100).unwrap();
        play.start(GAME, 2_000, None, "GamingPc").unwrap();
        play.end(GAME, 2_050).unwrap();
        let reply = play.record(GAME, 9_999).unwrap();
        assert_eq!(reply["total_secs"], 150);
        assert_eq!(reply["sessions"][0]["secs"], 100);
        assert_eq!(reply["sessions"][0]["host"], "GamingPc");
        assert_eq!(reply["sessions"][0]["device"], Value::Null);
        assert_eq!(reply["last_played"], 2_000);
        // An end of another game, or a second end, changes nothing.
        play.end(OTHER, 3_000).unwrap();
        play.end(GAME, 3_000).unwrap();
        assert_eq!(total_of(&record(dir.path()), GAME, 9_999), 150);
    }

    #[test]
    fn a_session_left_open_by_a_restart_is_closed_at_its_last_heartbeat() {
        let dir = tempfile::tempdir().unwrap();
        let play = record(dir.path());
        play.start(GAME, 1_000, None, "h").unwrap();
        play.heartbeat(1_060).unwrap();
        play.heartbeat(1_120).unwrap();
        // A heartbeat from a clock that went back is ignored.
        play.heartbeat(1_010).unwrap();
        drop(play); // the host is killed here
        let play = record(dir.path());
        let reply = play.record(GAME, 50_000).unwrap();
        assert_eq!(reply["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(reply["sessions"][0]["end"], 1_120);
        assert_eq!(reply["total_secs"], 120, "not open-ended");
        // A start right after the restart opens a new one; the old stays closed.
        play.start(GAME, 60_000, None, "h").unwrap();
        play.end(GAME, 60_010).unwrap();
        assert_eq!(total_of(&play, GAME, 0), 130);
    }

    #[test]
    fn a_start_while_another_session_is_open_closes_it_at_its_heartbeat() {
        let dir = tempfile::tempdir().unwrap();
        let play = record(dir.path());
        play.start(GAME, 1_000, None, "h").unwrap();
        play.heartbeat(1_060).unwrap();
        play.start(OTHER, 2_000, None, "h").unwrap();
        assert_eq!(total_of(&play, GAME, 9_000), 60);
        // An end before its start (the clock went back) is a zero-length session.
        play.end(OTHER, 1_500).unwrap();
        assert_eq!(total_of(&play, OTHER, 9_000), 0);
    }

    #[test]
    fn a_sleep_with_the_game_open_is_not_play_time() {
        let dir = tempfile::tempdir().unwrap();
        let play = record(dir.path());
        play.start(GAME, 1_000, Some("TV".into()), "h").unwrap();
        play.heartbeat(1_060).unwrap();
        play.ended_by(GAME, "game-quit", None, 1_070).unwrap();
        // Ten hours asleep, then awake for another 90 s.
        play.heartbeat(37_060).unwrap();
        play.heartbeat(37_120).unwrap();
        play.end(GAME, 37_150).unwrap();
        let reply = play.record(GAME, 40_000).unwrap();
        assert_eq!(reply["total_secs"], 60 + 90);
        assert_eq!(reply["sessions"].as_array().unwrap().len(), 2);
        assert_eq!(reply["sessions"][0]["end"], 1_060);
        assert_eq!(reply["sessions"][0]["ended_by"], Value::Null);
        assert_eq!(reply["sessions"][1]["start"], 37_060);
        assert_eq!(reply["sessions"][1]["device"], "TV");
        assert_eq!(reply["sessions"][1]["ended_by"], "game-quit");
        // The game ends at the wake-up itself, before another heartbeat.
        play.start(GAME, 50_000, None, "h").unwrap();
        play.heartbeat(50_060).unwrap();
        play.end(GAME, 90_000).unwrap();
        assert_eq!(total_of(&play, GAME, 99_999), 60 + 90 + 60);
    }

    #[test]
    fn a_session_keeps_the_first_end_said_and_an_old_record_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mygs/play-record.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // A version 1 record from before this change, with a session left open.
        std::fs::write(
            &path,
            r#"{"version":1,"games":{"aa":{"sessions":[{"start":1,"end":5,"device":null,"host":"h"}]}},
            "open":{"game":"aa","start":10,"heartbeat":70,"device":null,"host":"h"},"marks_migrated":true}"#,
        )
        .unwrap();
        let play = record(dir.path());
        let reply = play.record(GAME, 100).unwrap();
        assert_eq!(reply["sessions"][0]["ended_by"], Value::Null);
        assert_eq!(reply["sessions"][1]["ended_by"], "host-stopping");
        play.start(GAME, 200, None, "h").unwrap();
        // MyGS closed it; the game's own exit after the close does not relabel it.
        play.ended_by(GAME, "closed-by-mygs", None, 250).unwrap();
        play.ended_by(GAME, "game-killed", Some("ignored"), 250)
            .unwrap();
        play.ended_by(OTHER, "game-crashed", None, 250).unwrap();
        play.end(GAME, 260).unwrap();
        let reply = record(dir.path()).record(GAME, 300).unwrap();
        assert_eq!(reply["sessions"][2]["ended_by"], "closed-by-mygs");
        assert_eq!(reply["sessions"][2]["ended_by_message"], Value::Null);
        // The first end keeps its declared message too.
        play.start(GAME, 350, None, "h").unwrap();
        play.ended_by(
            GAME,
            "game-exited-with-error",
            Some("The build is missing. Run setup again."),
            360,
        )
        .unwrap();
        play.ended_by(GAME, "game-crashed", None, 370).unwrap();
        play.end(GAME, 380).unwrap();
        let reply = play.record(GAME, 390).unwrap();
        assert_eq!(reply["sessions"][3]["ended_by"], "game-exited-with-error");
        assert_eq!(
            reply["sessions"][3]["ended_by_message"],
            "The build is missing. Run setup again."
        );
        // The played loop closed the session a moment before the notice: still labelled.
        play.start(GAME, 400, None, "h").unwrap();
        play.end(GAME, 460).unwrap();
        play.ended_by(GAME, "game-quit", None, 461).unwrap();
        // A notice long after labels nothing.
        play.start(GAME, 500, None, "h").unwrap();
        play.end(GAME, 560).unwrap();
        play.ended_by(GAME, "game-quit", None, 600).unwrap();
        let reply = play.record(GAME, 700).unwrap();
        assert_eq!(reply["sessions"][4]["ended_by"], "game-quit");
        assert_eq!(reply["sessions"][5]["ended_by"], Value::Null);
    }

    #[test]
    fn a_session_from_a_streamed_device_names_that_device() {
        let dir = tempfile::tempdir().unwrap();
        let play = record(dir.path());
        play.start(GAME, 10, Some("Living room TV".into()), "GamingPc")
            .unwrap();
        play.end(GAME, 20).unwrap();
        let reply = play.record(GAME, 30).unwrap();
        assert_eq!(reply["sessions"][0]["device"], "Living room TV");
        assert_eq!(reply["sessions"][0]["host"], "GamingPc");
    }

    #[test]
    fn the_games_played_come_with_the_last_started_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mygs/play-record.json");
        let play = PlayRecord::load(path, &BTreeMap::new());
        assert!(play.played().is_empty());
        let (first, last) = ("a".repeat(64), "b".repeat(64));
        for (game, at) in [(&last, 1_800_000_000), (&first, 1_700_000_000)] {
            play.start(game, at, None, "h").unwrap();
            play.end(game, at + 10).unwrap();
        }
        assert_eq!(play.played(), [last, first]);
    }

    #[test]
    fn last_played_is_copied_from_the_marks_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mygs/play-record.json");
        let legacy = BTreeMap::from([(GAME.to_owned(), 1_700_000_100u64)]);
        let play = PlayRecord::load(path.clone(), &legacy);
        assert_eq!(play.last_played(GAME), Some(1_700_000_100));
        play.start(GAME, 1_800_000_000, None, "h").unwrap();
        play.end(GAME, 1_800_000_010).unwrap();
        drop(play);
        // A second load with the same (or an older) marks file changes nothing.
        let again = PlayRecord::load(path.clone(), &legacy);
        assert_eq!(again.last_played(GAME), Some(1_800_000_000));
        let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(written["version"], 1);
        assert_eq!(written["marks_migrated"], true);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn status_changes_append_history_and_ratings_outside_1_to_5_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let play = record(dir.path());
        assert!(play.set_status(GAME, "playing", 10).unwrap());
        assert!(!play.set_status(GAME, "playing", 11).unwrap());
        assert!(play.set_status(GAME, "beaten", 20).unwrap());
        let error = play.set_status(GAME, "finished", 30).unwrap_err();
        assert_eq!(
            crate::host_daemon::errors::typed(&error).unwrap().code,
            codes::INVALID_REQUEST
        );
        let reply = play.record(GAME, 40).unwrap();
        assert_eq!(reply["status"], "beaten");
        assert_eq!(
            reply["status_history"],
            json!([{"status": "playing", "at": 10}, {"status": "beaten", "at": 20}])
        );
        for bad in [0, 6, -1] {
            let error = play.set_rating(GAME, Some(bad)).unwrap_err();
            assert_eq!(
                crate::host_daemon::errors::typed(&error).unwrap().code,
                codes::INVALID_REQUEST
            );
        }
        assert!(play.set_rating(GAME, Some(4)).unwrap());
        assert_eq!(play.record(GAME, 0).unwrap()["rating"], 4);
        assert!(play.set_rating(GAME, None).unwrap());
        assert_eq!(play.record(GAME, 0).unwrap()["rating"], Value::Null);
        // The route body shapes.
        let wrong = write(&play, GAME, "rating", Some(&json!({"rating": "five"})), 0).unwrap_err();
        assert_eq!(
            crate::host_daemon::errors::typed(&wrong).unwrap().code,
            codes::INVALID_REQUEST
        );
        let extra = json!({"rating": 2, "status": "dropped"});
        assert!(write(&play, GAME, "rating", Some(&extra), 0).is_err());
        let reply = write(
            &play,
            GAME,
            "status",
            Some(&json!({"status": "dropped"})),
            50,
        )
        .unwrap();
        assert_eq!(reply["status"], "dropped");
    }

    #[test]
    fn for_you_matches_the_decision_examples() {
        const HOUR: u64 = 3600;
        const DAY: u64 = 24 * HOUR;
        let now = 30 * DAY;
        let session = |hours, days_ago| {
            let end = now - days_ago * DAY;
            Session {
                start: end - hours * HOUR,
                end,
                device: None,
                host: "h".into(),
                ended_by: None,
                ended_by_message: None,
            }
        };
        let recent = Game {
            sessions: vec![session(2, 1)],
            ..Default::default()
        };
        let long_time = Game {
            sessions: vec![session(3, 21)],
            seeded_secs: Some(27 * HOUR),
            ..Default::default()
        };
        let installed_at = |at| LibraryDates {
            installed_at: Some(at),
            installed: true,
            ..Default::default()
        };
        for (game, dates, hours, expected) in [
            (recent, LibraryDates::default(), 2, 2.2),
            (long_time, installed_at(now), 30, 1.6),
            (Game::default(), installed_at(now - DAY), 0, 1.2),
            (Game::default(), LibraryDates::default(), 0, 0.0),
        ] {
            let score = for_you(&game, &dates, hours * HOUR, now);
            assert!((score - expected).abs() < 0.1, "{score} vs {expected}");
        }
    }

    #[test]
    fn library_observation_migrates_old_games_once_and_tracks_reinstalls() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mygs/play-record.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            br#"{"version":1,"games":{"aa":{"rating":3}},"marks_migrated":true}"#,
        )
        .unwrap();
        let play = record(dir.path());
        let initial = [(GAME, true), (OTHER, false), ("old-installed", true)];
        assert!(play.observe_library(initial, 1_000).unwrap());
        drop(play);
        let play = record(dir.path());
        assert!(!play.observe_library(initial, 2_000).unwrap());
        play.read(|file| {
            assert!(file.library_observed);
            assert_eq!(file.games[GAME].rating, Some(3));
            assert_eq!(
                file.games.len(),
                1,
                "scan dates are kept out of play history"
            );
            assert_eq!(file.library_dates.len(), initial.len());
            for dates in file.library_dates.values() {
                assert_eq!((dates.added_at, dates.installed_at), (None, None));
            }
        });
        play.observe_library([(GAME, false), (OTHER, true), ("new", true)], 3_000)
            .unwrap();
        let mut summary = json!({});
        play.summarize("new", 3_000, 0, &mut summary);
        assert_eq!(summary["for_you"], 2.5);
        play.observe_library([(GAME, true), ("new", false)], 4_000)
            .unwrap();
        drop(play);
        let play = record(dir.path());
        play.read(|file| {
            assert_eq!(file.library_dates[GAME].installed_at, Some(4_000));
            assert_eq!(file.library_dates[OTHER].installed_at, Some(3_000));
            assert_eq!(file.library_dates[OTHER].added_at, None);
            assert_eq!(file.library_dates["new"].added_at, Some(3_000));
            assert_eq!(file.library_dates["new"].installed_at, None);
        });
    }

    #[test]
    fn steam_minutes_seed_once_and_never_double() {
        let dir = tempfile::tempdir().unwrap();
        let play = record(dir.path());
        let seed = |game: &str, secs: u64| play.seed(&[(game.to_owned(), secs)]).unwrap();
        assert_eq!(seed(GAME, 600), 1);
        assert_eq!(seed(GAME, 600), 0, "only once");
        assert_eq!(seed(GAME, 900), 0, "a later, larger figure is not taken");
        play.start(GAME, 1_000, None, "h").unwrap();
        play.end(GAME, 1_100).unwrap();
        let reply = play.record(GAME, 0).unwrap();
        assert_eq!(reply["seeded_secs"], 600);
        assert_eq!(reply["total_secs"], 700);
        // A game MyGS has sessions of already is never seeded: Steam counted those too.
        play.start(OTHER, 2_000, None, "h").unwrap();
        assert_eq!(seed(OTHER, 300), 0, "not while it runs");
        play.end(OTHER, 2_010).unwrap();
        assert_eq!(seed(OTHER, 300), 0);
        assert_eq!(seed("cc", 0), 0, "no figure, nothing taken");
        assert!(play.record("cc", 0).unwrap()["seeded_secs"].is_null());
        let again = record(dir.path());
        assert_eq!(
            again
                .seed(&[(GAME.into(), 600), ("dd".into(), 60)])
                .unwrap(),
            1
        );
        assert_eq!(total_of(&again, GAME, 0), 700);
        assert_eq!(total_of(&again, "dd", 0), 60);
    }

    #[test]
    fn an_unusable_file_is_left_alone_and_refuses_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mygs/play-record.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, br#"{"version":2}"#).unwrap();
        let play = PlayRecord::load(path.clone(), &BTreeMap::from([(GAME.to_owned(), 5)]));
        assert!(play.record(GAME, 0).is_none());
        assert!(play.start(GAME, 1, None, "h").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), br#"{"version":2}"#);
    }

    #[test]
    fn screenshots_are_listed_and_found_by_id() {
        let dir = tempfile::tempdir().unwrap();
        let play = record(dir.path());
        let id = play.new_screenshot_id(1_700_000_000_000);
        assert!(screenshot_id(&id));
        let shot = Screenshot {
            id: id.clone(),
            at: 1_700_000_000,
            width: 1920,
            height: 1080,
        };
        play.add_screenshot(GAME, shot).unwrap();
        assert_ne!(
            play.new_screenshot_id(1_700_000_000_000),
            id,
            "a used id is not given again"
        );
        assert_eq!(
            play.screenshot_file(&id).unwrap(),
            format!("{GAME}/{id}.png")
        );
        assert_eq!(play.screenshots(), dir.path().join("mygs/screenshots"));
        assert!(play.screenshot_file("../../etc/passwd").is_none());
        assert!(play.screenshot_file("0000000000000000").is_none());
        let reply = play.record(GAME, 0).unwrap();
        assert_eq!(reply["screenshots"][0]["width"], 1920);
        assert!(
            reply
                .to_string()
                .find(dir.path().to_str().unwrap())
                .is_none(),
            "no paths"
        );
    }

    #[test]
    fn the_list_summarises_every_game() {
        let dir = tempfile::tempdir().unwrap();
        let play = record(dir.path());
        play.start(GAME, 100, None, "h").unwrap();
        play.end(GAME, 160).unwrap();
        play.set_rating(OTHER, Some(5)).unwrap();
        let list = play.list(0).unwrap();
        assert_eq!(
            list["games"],
            json!([
                {"game": GAME, "total_secs": 60, "last_played": 100, "rating": null, "status": null},
                {"game": OTHER, "total_secs": 0, "last_played": null, "rating": 5, "status": null},
            ])
        );
    }
}
