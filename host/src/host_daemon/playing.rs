//! While hosting runs, the worker hears whether a game is played here, and which game plays
//! on this host's own screen, so devices may join it with a controller.
use super::supervise::{self, State};
use super::{Shared, blocking};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const PLAYING_POLL: Duration = Duration::from_millis(500);

pub(super) async fn host_name(shared: &Shared) -> String {
    let path = shared.prefs_path();
    blocking(move || {
        super::prefs::Preferences::read(&path)
            .unwrap_or_default()
            .effective_host_name()
    })
    .await
}

/// The game played on this host's own screen, and its reservation id, once it has started.
pub(super) fn local_game(shared: &Shared) -> Option<(String, String)> {
    let admission = super::lock(&shared.admission);
    admission.active_game().filter(|(_, local)| *local)?;
    admission
        .running()
        .map(|(session, game)| (game.to_owned(), session.to_owned()))
}

/// The worker's `playing`: with a local game, its game and instance, and `owner`, this
/// device's id in the group, which holds it.
fn playing_request(playing: bool, local: Option<&(String, String)>, owner: Option<&str>) -> Value {
    json!({"op": "playing", "active": playing,
        "local_game": local.map(|(game, _)| game), "local_instance": local.map(|(_, id)| id),
        "local_owner": local.and(owner)})
}

pub async fn watch(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(PLAYING_POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut sent = None;
    loop {
        tick.tick().await;
        // This host's now playing record, kept current for the watchers.
        let record = record(&shared).await;
        if !hosting(&shared) {
            sent = None;
            continue;
        }
        // State is read under the lock, so a `push` is never followed by an older word.
        let _one = shared.retype_lock.lock().await;
        send(&shared, &mut sent, record).await;
    }
}

/// `playing` now, outside the poll: a local takeover's `acquired` needs the worker's device
/// view socket in its reply. None while hosting is off or the worker failed.
pub(super) async fn push(shared: &Arc<Shared>) -> Option<Value> {
    if !hosting(shared) {
        return None;
    }
    let record = record(shared).await;
    let _one = shared.retype_lock.lock().await;
    send(shared, &mut None, record).await
}

fn hosting(shared: &Shared) -> bool {
    matches!(shared.hosting.view().state, State::Ready | State::Blocked)
}
async fn record(shared: &Arc<Shared>) -> Option<mss_transport::group::now_playing::NowPlaying> {
    let shared = shared.clone();
    blocking(move || super::now_playing::record(&shared)).await
}

type Sent = (
    u64,
    bool,
    Option<(String, String)>,
    bool,
    Option<String>,
    Option<mss_transport::group::now_playing::NowPlaying>,
);
/// Reads what is played here and tells the worker, unless it is what `sent` says was told.
/// Hold `retype_lock`. Returns the worker's reply.
async fn send(
    shared: &Arc<Shared>,
    sent: &mut Option<Sent>,
    record: Option<mss_transport::group::now_playing::NowPlaying>,
) -> Option<Value> {
    let owner = record.as_ref().map(|record| record.host.clone());
    let (playing, local, takeover) = blocking({
        let shared = shared.clone();
        move || {
            let state = shared.run_state();
            let local = local_game(&shared);
            let takeover = local.is_some() && super::lock(&shared.admission).takeover();
            (state.game.is_some() || state.pc_busy, local, takeover)
        }
    })
    .await;
    let worker = shared.hosting.starts();
    let now = Some((
        worker,
        playing,
        local.clone(),
        takeover,
        owner.clone(),
        record.clone(),
    ));
    if *sent == now {
        return None;
    }
    let mut request = playing_request(playing, local.as_ref(), owner.as_deref());
    request["now_playing"] = json!(record);
    if takeover {
        request["local_takeover"] = json!(true);
    }
    if let Some((game, _)) = &local {
        let snapshot = shared.local.snapshot();
        if snapshot.id == *game {
            request["local_name"] = json!(snapshot.title);
        }
        if let Some(profile) = shared.local.controller_profile(game) {
            request["extension_profile"] = json!(profile);
        }
        let data = mygs_library::layout::data(&shared.options.library.data_home);
        let game = game.clone();
        let layouts = blocking(move || crate::controller_layouts::for_game(&data, &game)).await;
        request["controller_layouts"] = json!(layouts);
    }
    let reply = supervise::management(
        &shared.paths.management,
        &request,
        shared.options.timing.management_timeout,
    )
    .await
    .ok()
    .filter(|reply| reply["ok"] == true)?;
    *sent = now;
    Some(reply)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    #[test]
    fn the_worker_hears_the_local_game_and_its_instance() {
        let local = ("g".to_owned(), "id1".to_owned());
        let request = super::playing_request(true, Some(&local), Some("host-id"));
        assert_eq!(
            request,
            json!({"op": "playing", "active": true,
            "local_game": "g", "local_instance": "id1", "local_owner": "host-id"})
        );
        let parsed: crate::management::Request = serde_json::from_value(request).unwrap();
        assert!(matches!(parsed, crate::management::Request::Playing {
            local_instance: Some(id), local_owner: Some(owner), .. } if id == "id1" && owner == "host-id"));
        let mut with_record = super::playing_request(true, None, Some("host-id"));
        with_record["now_playing"] = json!({"host": "h", "game": "g", "screen": "tv",
            "screen_name": "TV", "state": "starting", "started_at": 5, "seq": 1});
        let parsed: crate::management::Request = serde_json::from_value(with_record).unwrap();
        assert!(matches!(parsed, crate::management::Request::Playing {
            now_playing: Some(record), .. } if record.screen == "tv" && record.seq == 1));
        // Local takeover rides the same word.
        let mut taken = super::playing_request(true, Some(&local), Some("host-id"));
        taken["local_takeover"] = json!(true);
        let parsed: crate::management::Request = serde_json::from_value(taken).unwrap();
        assert!(matches!(
            parsed,
            crate::management::Request::Playing {
                local_takeover: true,
                ..
            }
        ));
        let idle = super::playing_request(false, None, Some("host-id"));
        assert_eq!(idle["local_game"], Value::Null);
        assert_eq!(idle["local_owner"], Value::Null, "no local game, no holder");
    }
}
