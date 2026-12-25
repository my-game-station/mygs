//! The group's now playing table: this host's own record, made here from the same
//! facts as control `status`, and the members' records the worker forwards. Every effective
//! change bumps `generation`; the etag is `np-<daemon start nonce>-<generation>`.
use super::{Shared, lock};
use mss_transport::group::now_playing::{NowPlaying, PlayState};
use serde_json::{Value, json};
use tokio::sync::watch;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    pub own: Option<NowPlaying>,
    pub members: Vec<NowPlaying>,
    pub generation: u64,
}

pub struct Watch {
    nonce: String,
    table: watch::Sender<Table>,
}

impl Default for Watch {
    fn default() -> Self {
        Watch {
            nonce: uuid::Uuid::new_v4().simple().to_string()[..8].to_owned(),
            table: watch::channel(Table::default()).0,
        }
    }
}

impl Watch {
    pub fn subscribe(&self) -> watch::Receiver<Table> {
        self.table.subscribe()
    }
    pub fn table(&self) -> Table {
        self.table.borrow().clone()
    }
    pub fn etag(&self, table: &Table) -> String {
        format!("np-{}-{}", self.nonce, table.generation)
    }
    /// Stamp this host's record after the last one and keep it; an unchanged record keeps
    /// its stamp and the generation.
    pub fn set_own(&self, next: NowPlaying) -> NowPlaying {
        let mut stamped = None;
        self.table.send_if_modified(|table| {
            let next = NowPlaying::follow(table.own.as_ref(), next, now_ms());
            stamped = Some(next.clone());
            if table.own.as_ref() == Some(&next) {
                return false;
            }
            table.own = Some(next);
            table.generation += 1;
            true
        });
        stamped.expect("set_own ran")
    }
    /// Member `host`'s record as the worker holds it now; None drops it.
    pub fn set_member(&self, host: &str, record: Option<NowPlaying>) {
        self.table.send_if_modified(|table| {
            if table.own.as_ref().is_some_and(|own| own.host == host)
                || record.as_ref().is_some_and(|record| record.host != host)
            {
                return false;
            }
            let at = table.members.iter().position(|kept| kept.host == host);
            match (at, record) {
                (Some(at), Some(record)) if table.members[at] == record => return false,
                (Some(at), Some(record)) => table.members[at] = record,
                (Some(at), None) => {
                    table.members.remove(at);
                }
                (None, Some(record)) => {
                    table.members.push(record);
                    table.members.sort_by(|a, b| a.host.cmp(&b.host));
                }
                (None, None) => return false,
            }
            table.generation += 1;
            true
        });
    }
    /// A new worker: it posts every member's record again.
    pub fn reset_members(&self) {
        self.table.send_if_modified(|table| {
            if table.members.is_empty() {
                return false;
            }
            table.members.clear();
            table.generation += 1;
            true
        });
    }
}

fn now_ms() -> u64 {
    mss_transport::group::station::now_ms()
}

/// `{"playing":[..]}`: one entry per host that plays a game. `local`: this host's own id
/// shows as `"local"` (the desktop). `yours`: whether a screen id is the caller's device.
pub fn snapshot(table: &Table, local: Option<&str>, yours: impl Fn(&str) -> bool) -> Value {
    let playing: Vec<Value> = table
        .own
        .iter()
        .chain(&table.members)
        .filter_map(|record| {
            let game = record.game.as_deref()?;
            let host = match local {
                Some(me) if me == record.host => "local",
                _ => record.host.as_str(),
            };
            let device = if record.screen_name.trim().is_empty() {
                "Device"
            } else {
                record.screen_name.as_str()
            };
            Some(json!({
                "hostId": host,
                "gameId": game,
                "device": device,
                "deviceId": record.screen,
                "yours": yours(&record.screen),
                "state": record.state,
            }))
        })
        .collect();
    json!({ "playing": playing })
}

/// The feature route: a long poll on the table's etag.
pub const PATH: &str = "/mygs/v1/now-playing";
/// How long a poll with the current etag waits for a change; under the 20 s feature deadline.
pub const HOLD: std::time::Duration = std::time::Duration::from_secs(15);

/// `GET /mygs/v1/now-playing`: 200 at once without `if_none_match` or with a stale etag;
/// with the current one, 200 when the table changes within `hold`, else 304. `hostId` is
/// always the host's device id; `yours` is a screen that is the caller.
pub(super) async fn route(
    shared: &Shared,
    method: &str,
    client: Option<&crate::feature::TrustedClient>,
    if_none_match: Option<&str>,
    hold: std::time::Duration,
) -> super::wire::WireReply {
    use super::wire::WireReply;
    if method != "GET" {
        return WireReply::error(405, "method-not-allowed");
    }
    let mut table = shared.now_playing.subscribe();
    let current = shared.now_playing.etag(&table.borrow_and_update());
    if if_none_match == Some(current.as_str())
        && !matches!(
            tokio::time::timeout(hold, table.changed()).await,
            Ok(Ok(()))
        )
    {
        return WireReply {
            status: 304,
            body: Vec::new(),
            etag: Some(current),
            ..WireReply::json(304, &Value::Null)
        };
    }
    let table = table.borrow().clone();
    let caller = client.map(|client| client.id.as_str());
    let body = snapshot(&table, None, |screen| {
        caller.is_some_and(|caller| screen == caller || crate::group::client_id(screen) == caller)
    });
    WireReply {
        etag: Some(shared.now_playing.etag(&table)),
        ..WireReply::json(200, &body)
    }
}

/// control `{"type":"play.watch"}`: one snapshot line at once, then one per change, until
/// the client closes its side (EOF) or a line cannot be written within the IO timeout.
/// This host shows as `"local"`; `yours` is a screen that is this host.
pub(super) async fn watch(shared: &Shared, stream: &mut tokio::net::UnixStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut table = shared.now_playing.subscribe();
    let mut extra = [0u8; 256];
    loop {
        let line = {
            let table = table.borrow_and_update();
            let me = table.own.as_ref().map(|own| own.host.clone());
            let mut line = snapshot(&table, me.as_deref(), |screen| {
                me.as_deref() == Some(screen)
            })
            .to_string()
            .into_bytes();
            line.push(b'\n');
            line
        };
        let written = tokio::time::timeout(super::wire::IO_TIMEOUT, stream.write_all(&line)).await;
        if !matches!(written, Ok(Ok(()))) {
            return;
        }
        tokio::select! {
            changed = table.changed() => if changed.is_err() { return },
            read = stream.read(&mut extra) => if matches!(read, Ok(0) | Err(_)) { return },
        }
    }
}

/// Who shows the game here, as control `status` names it: `None` is this host's own screen
/// (its window or a self-stream), else the device's name and id (the id only with a name).
pub(super) fn screen(
    shared: &Shared,
    native: &Value,
    owner_id: Option<&str>,
    local_running: bool,
) -> Option<(String, Option<String>)> {
    // A device that plays the game on this host's own screen is the playing device.
    if let Some(held) = super::local_remote::held(shared) {
        return Some((held.name, Some(held.device)));
    }
    if local_running || native["self_stream"] == true {
        return None;
    }
    let name = native["connections"]
        .as_array()
        .and_then(|devices| devices.iter().find(|d| d["owns_session"] == true))
        .or_else(|| {
            native["paired_devices"].as_array().and_then(|devices| {
                devices
                    .iter()
                    .find(|d| d["id"].as_str().is_some_and(|id| Some(id) == owner_id))
            })
        })
        .and_then(|device| device["name"].as_str())
        .unwrap_or("");
    let id = owner_id.filter(|_| !name.is_empty()).map(str::to_owned);
    Some((name.to_owned(), id))
}

/// This host's record now, stamped and kept in the table. None while the group files are
/// unreadable. Blocking (group files, flock probe).
pub fn record(shared: &Shared) -> Option<NowPlaying> {
    let (me, _, state) = crate::group::read_only(&shared.paths.native)
        .inspect_err(|error| {
            mygs_library::log::line("group", &format!("now playing unknown: {error:#}"));
        })
        .ok()?;
    let view = shared.hosting.view();
    let local_running = shared.local_played();
    let (admitted, client, preparing) = {
        let admission = lock(&shared.admission);
        (
            admission
                .active_game()
                .filter(|(_, local)| !local || !admission.closing())
                .map(|(game, _)| game.to_owned()),
            admission.active_client().map(str::to_owned),
            admission.preparing(),
        )
    };
    let owner_id = client
        .as_deref()
        .or_else(|| view.native["owner_uuid"].as_str());
    let local = shared.local.snapshot();
    let starting =
        preparing || (admitted.is_some() && !local_running && !view.stream_game_running());
    let game = admitted
        .or_else(|| view.native["running"].as_str().map(str::to_owned))
        .or_else(|| (local_running && !local.id.is_empty()).then(|| local.id.clone()));
    let my_name = state
        .members
        .get(&me)
        .map(|member| member.name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            super::prefs::Preferences::read(&shared.prefs_path())
                .unwrap_or_default()
                .effective_host_name()
        });
    // Devices are named by the daemon's client ids (UUID shaped); the record uses group ids.
    let member = |id: &str| {
        state
            .members
            .iter()
            .find(|(member, _)| member.as_str() == id || crate::group::client_id(member) == id)
            .map(|(member, card)| (member.clone(), card.name.clone()))
    };
    let (screen, screen_name) = match screen(shared, &view.native, owner_id, local_running) {
        _ if game.is_none() => (me.clone(), my_name),
        None => (me.clone(), my_name),
        Some((name, id)) => match id.as_deref().and_then(member) {
            Some((member, member_name)) => (member, member_name),
            None => (id.unwrap_or_default(), name),
        },
    };
    let screen_name = if screen_name.trim().is_empty() {
        "Device".to_owned()
    } else {
        // Members refuse longer names (`NowPlaying::valid`).
        screen_name
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect()
    };
    Some(shared.now_playing.set_own(NowPlaying {
        host: me,
        state: if starting && game.is_some() {
            PlayState::Starting
        } else {
            PlayState::Playing
        },
        game,
        screen,
        screen_name,
        started_at: 0,
        seq: 0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(host: &str, game: Option<&str>, screen: &str) -> NowPlaying {
        NowPlaying {
            host: host.into(),
            game: game.map(str::to_owned),
            screen: screen.into(),
            screen_name: String::new(),
            state: PlayState::Starting,
            started_at: 0,
            seq: 0,
        }
    }

    #[test]
    fn the_table_bumps_only_on_change_and_names_this_host_local() {
        let watch = Watch::default();
        watch.set_own(record("me", Some("g"), "tv"));
        assert_eq!(watch.table().generation, 1);
        watch.set_own(record("me", Some("g"), "tv"));
        assert_eq!(watch.table().generation, 1, "unchanged");
        watch.set_member("me", Some(record("me", Some("x"), "x")));
        watch.set_member("c", Some(record("b", None, "b")));
        assert_eq!(
            watch.table().generation,
            1,
            "a member speaks only for itself"
        );
        watch.set_member("b", Some(record("b", None, "b")));
        let table = watch.table();
        assert_eq!(table.generation, 2);
        assert_eq!(table.members.len(), 1);
        watch.set_member("b", Some(record("b", None, "b")));
        assert_eq!(watch.table().generation, 2);
        assert!(watch.etag(&table).starts_with("np-"));
        assert!(watch.etag(&table).ends_with("-2"));
        let shown = snapshot(&table, Some("me"), |screen| screen == "tv");
        assert_eq!(
            shown,
            json!({"playing":[{"hostId":"local","gameId":"g","device":"Device",
                "deviceId":"tv","yours":true,"state":"starting"}]})
        );
        assert_eq!(
            snapshot(&table, None, |_| false)["playing"][0]["hostId"],
            "me"
        );
        watch.set_member("b", None);
        assert!(watch.table().members.is_empty());
        watch.set_member("b", Some(record("b", None, "b")));
        watch.reset_members();
        assert!(watch.table().members.is_empty());
        assert_eq!(watch.table().generation, 5);
    }
}
