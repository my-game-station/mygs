//! `group.*` and `device.rename`, owner-only on the control socket. The worker owns
//! `group.json` (single writer), so every change is forwarded to it (`management` op
//! `group`); while hosting is off, `group.status` is read from the files and changes are
//! refused. `group.device-key` gives the bridge this device's key and is never logged;
//! `group.peer` gives it what reaching one member takes, `group.sync` asks the worker to
//! sync toward one member now, and `group.reported` keeps what a member's status reported of
//! itself (Tailscale names, Wake addresses) in the reach hints. These four are for the
//! bridge only, never the app.
use super::control::fail;
use super::supervise::{self, State};
use super::{Shared, blocking};
use crate::join::clean_name;
use mss_transport::group::station as flow;
use mygs_store_contract::codes;
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// Notification key of a waiting join request: `group-join:<request>`.
const JOIN_KEY: &str = "group-join:";

pub(super) async fn handle(
    shared: &Arc<Shared>,
    kind: &str,
    request: &Map<String, Value>,
) -> Value {
    if let Some(refusal) = refuse_bad_names(kind, request) {
        return refusal;
    }
    match kind {
        "group.device-key" => match shared.identity() {
            Ok(identity) => device_key(&identity),
            Err(_) => fail(codes::STORAGE),
        },
        "group.peer" => peer(shared, request).await,
        "device.rename" => rename_device(shared, request).await,
        _ if worker_up(shared) => forward(shared, kind, request).await,
        "group.status" => offline_status(shared).await,
        _ => fail(codes::CONNECTION_REQUIRED),
    }
}

fn worker_up(shared: &Shared) -> bool {
    shared.hosting.view().state == State::Ready
}

async fn forward(shared: &Shared, kind: &str, request: &Map<String, Value>) -> Value {
    let mut body = request.clone();
    body.insert("type".into(), json!(kind));
    supervise::management(
        &shared.paths.management,
        &json!({"op": "group", "request": body}),
        shared.options.timing.management_timeout,
    )
    .await
    .unwrap_or_else(|error| {
        mygs_library::log::line("group", &format!("{kind}: {error:#}"));
        fail(codes::CONNECTION_REQUIRED)
    })
}

/// `{"certificate","key"}`, lowercase hex DER, for the bridge only.
fn device_key(identity: &mss_transport::ServerIdentity) -> Value {
    let hex = |bytes: &[u8]| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };
    json!({
        "certificate": hex(identity.certificate_der()),
        "key": hex(identity.private_key_der()),
    })
}

/// `group.peer {"device"}`: the member's certificate, hints and the group's reach key, read
/// from the files; `not-member` for anyone else.
async fn peer(shared: &Shared, request: &Map<String, Value>) -> Value {
    let device = request
        .get("device")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let native = shared.paths.native.clone();
    blocking(move || match crate::group::peer(&native, &device) {
        Ok(Some(peer)) => {
            let mut reply = peer.json();
            reply["ok"] = json!(true);
            reply
        }
        Ok(None) => fail(codes::NOT_MEMBER),
        Err(_) => fail(codes::STORAGE),
    })
    .await
}

/// Names the owner typed: the group's rule (1 to 40 characters, trimmed, no control
/// characters). `group_name` may be absent ("Home").
fn refuse_bad_names(kind: &str, request: &Map<String, Value>) -> Option<Value> {
    let key = match kind {
        "group.rename" | "device.rename" => "name",
        "group.decide" if request.contains_key("group_name") => "group_name",
        _ => return None,
    };
    let valid = request
        .get(key)
        .and_then(Value::as_str)
        .is_some_and(|name| clean_name(name).is_some());
    (!valid).then(|| fail(codes::VALUE_INVALID))
}

/// `hosting.name` stays the single source while alone; in a group the worker also signs
/// `rename-device`.
async fn rename_device(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let name = request
        .get("name")
        .and_then(Value::as_str)
        .and_then(clean_name)
        .unwrap_or_default();
    if !worker_up(shared) && in_group(shared).await {
        return fail(codes::CONNECTION_REQUIRED);
    }
    let mut set = Map::new();
    set.insert("key".into(), json!("hosting.name"));
    set.insert("scope".into(), json!("host"));
    set.insert("value".into(), json!(name));
    let written = super::settings_control::handle(shared, "settings.set", &set).await;
    if written["ok"] != true || !worker_up(shared) {
        return written;
    }
    forward(shared, "device.rename", request).await
}

async fn in_group(shared: &Shared) -> bool {
    let native = shared.paths.native.clone();
    blocking(move || crate::group::read_only(&native).is_ok_and(|(_, info, _)| info.is_some()))
        .await
}

/// `group.status` while hosting is off: the stored group, nobody online.
async fn offline_status(shared: &Shared) -> Value {
    let native = shared.paths.native.clone();
    let prefs = shared.prefs_path();
    blocking(move || {
        let name = super::prefs::Preferences::read(&prefs)
            .unwrap_or_default()
            .effective_host_name();
        match crate::group::read_only(&native) {
            Ok((me, info, state)) => {
                let mut status = flow::status_of(
                    &me,
                    &name,
                    mss_transport::group::DeviceKind::Computer,
                    info.as_ref(),
                    &state,
                    |_| false,
                );
                status["offline"] = json!(true);
                status
            }
            Err(_) => fail(codes::STORAGE),
        }
    })
    .await
}

/// The worker's `{"group","incoming":[{"request","name"}]}`: one notification per waiting
/// request, gone when it settles. The worker sends none while a game is played.
pub(crate) fn post_incoming(shared: &Shared, body: &Map<String, Value>) -> bool {
    use super::notifications::{Action, Kind, Severity};
    let Some(incoming) = body.get("incoming").and_then(Value::as_array) else {
        return false;
    };
    let group = body.get("group").and_then(Value::as_str);
    let mut keep = Vec::new();
    for row in incoming {
        let (Some(request), Some(name)) = (row["request"].as_str(), row["name"].as_str()) else {
            continue;
        };
        let key = format!("{JOIN_KEY}{request}");
        if !shared.notifications.is_open(&key) {
            let body = match group {
                Some(group) => format!("{name} wants to join the {group} group"),
                None => format!("{name} wants to join"),
            };
            shared.notifications.post(
                &key,
                Kind::NeedsOwner,
                Severity::Info,
                "Join request",
                &body,
                Some(Action {
                    kind: "group_join".into(),
                    target: json!(request),
                }),
            );
        }
        keep.push(key);
    }
    shared.notifications.resolve_stale(JOIN_KEY, &keep);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_key_op_returns_the_host_key() {
        let identity = mss_transport::ServerIdentity::generate().unwrap();
        let reply = device_key(&identity);
        let hex = |bytes: &[u8]| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };
        assert_eq!(reply["certificate"], hex(identity.certificate_der()));
        assert_eq!(reply["key"], hex(identity.private_key_der()));
    }

    #[test]
    fn group_ops_refuse_bad_names() {
        let request = |key: &str, name: &str| {
            let mut map = Map::new();
            map.insert(key.into(), json!(name));
            map
        };
        let long = "x".repeat(41);
        for name in [
            "",
            "   ",
            long.as_str(),
            "a\nb",
            "tab\there",
            "\u{202E}evil",
        ] {
            for (kind, key) in [
                ("group.rename", "name"),
                ("device.rename", "name"),
                ("group.decide", "group_name"),
            ] {
                let refused = refuse_bad_names(kind, &request(key, name));
                assert_eq!(
                    refused.map(|r| r["error"].clone()),
                    Some(json!(codes::VALUE_INVALID)),
                    "{kind} {name:?}"
                );
            }
        }
        assert!(refuse_bad_names("group.rename", &request("name", " Den ")).is_none());
        assert!(refuse_bad_names("group.rename", &request("name", &"x".repeat(40))).is_none());
        assert!(refuse_bad_names("group.decide", &Map::new()).is_none());
        assert!(refuse_bad_names("group.rename", &Map::new()).is_some());
    }
}
