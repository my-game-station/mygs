//! `GET /mygs/v1/notifications`: this host's open notifications, for its own app and for paired
//! devices (the TV launcher). Read only. An action is sent as its kind only, never its target
//! (which may hold host ids or paths), but a question's id is sent as `ask`; an item whose text still looks like a path is left out.
//! `POST /mygs/v1/notifications/<id>/dismiss` is the owner's Dismiss (`notifications.dismiss`).
//! `POST /mygs/v1/notifications/<id>/try` is the "Not using the controller" item's Try
//! (`pad_notice`): the host takes the game and kind from its own item, never from the caller.
use super::notifications::{Kind, Notification, Notifications, Severity};
use super::wire::WireReply;
use super::{Shared, controllers::paired};
use crate::feature::TrustedClient;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

pub const PATH: &str = "/mygs/v1/notifications";

const LIMIT: usize = 50;

/// Whether `text` holds something that looks like an absolute or home path (`/x`, `~/x`,
/// `file:///x`, `C:\x`). A web address is none.
pub(super) fn has_path(text: &str) -> bool {
    text.split(|c: char| c.is_whitespace() || "\"'`(<[=:,".contains(c))
        .any(|word| {
            let rest = ["~/", "///", "/", "\\"]
                .iter()
                .find_map(|start| word.strip_prefix(start));
            rest.and_then(|r| r.chars().next())
                .is_some_and(|c| c.is_alphanumeric() || c == '.' || c == '_')
        })
}

/// The body sent: none for job items, whose bodies are raw worker status or fixes (paired
/// devices never get raw errors).
fn body(n: &Notification) -> &str {
    if n.key.starts_with("job:") {
        ""
    } else {
        &n.body
    }
}

/// The question an item is about, by its key.
fn ask(n: &Notification) -> Option<&str> {
    n.key.strip_prefix(super::ask_control::KEY)
}

/// Open items (not resolved, not dismissed), newest first (`list` order), at most `LIMIT`.
/// `asks`: the questions this viewer may read, and whether it caused each; another one's item is
/// left out whole.
pub fn present(items: &[Notification], asks: &HashMap<String, bool>) -> Value {
    let items: Vec<Value> = items
        .iter()
        .filter(|n| !n.resolved && !n.dismissed)
        .filter(|n| !has_path(&n.title) && !has_path(body(n)))
        .filter(|n| ask(n).is_none_or(|id| asks.contains_key(id)))
        .take(LIMIT)
        .map(|n| {
            let mut item = json!({
                "id": n.id,
                "kind": match n.kind { Kind::Event => "event", Kind::NeedsOwner => "needs_owner" },
                "severity": match n.severity {
                    Severity::Info => "info",
                    Severity::Warning => "warning",
                    Severity::Error => "error",
                },
                "title": n.title,
                "body": body(n),
                "created": n.created,
                "updated": n.updated,
                "count": n.count,
                "action": n.action.as_ref().map(|a| &a.kind),
            });
            if let Some(id) = ask(n) {
                item["ask"] = json!(id);
            }
            item
        })
        .collect();
    json!({ "items": items })
}

/// The id in `/mygs/v1/notifications/<id>/dismiss`.
pub fn dismiss_id(path: &str) -> Option<&str> {
    path.strip_prefix(PATH)?
        .strip_prefix('/')?
        .strip_suffix("/dismiss")
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

/// The id in `/mygs/v1/notifications/<id>/try`.
pub fn try_id(path: &str) -> Option<&str> {
    path.strip_prefix(PATH)?
        .strip_prefix('/')?
        .strip_suffix("/try")
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

/// The open item `id`'s Try arguments, when it is a "Not using the controller" item.
fn try_target(items: &[Notification], id: &str) -> Option<serde_json::Map<String, Value>> {
    items
        .iter()
        .find(|n| n.id == id && !n.resolved && !n.dismissed)?
        .action
        .as_ref()
        .filter(|a| a.kind == super::pad_notice::ACTION)?
        .target
        .as_object()
        .cloned()
}

/// Try: 204 once the game's controller type changed, 404 for no such open item or game,
/// 409 when the host refused the change (its cause is logged there).
pub(super) async fn try_route(
    shared: &Arc<Shared>,
    method: &str,
    id: &str,
    client: Option<&TrustedClient>,
) -> WireReply {
    if method != "POST" {
        return WireReply::error(405, "method-not-allowed");
    }
    if !paired(shared, client).await {
        return WireReply::error(403, "not-paired");
    }
    let Some(target) = try_target(&shared.notifications.list(), id) else {
        return WireReply::error(404, "not-found");
    };
    let reply = super::pad_notice::try_kind(shared, &target).await;
    match reply["error"].as_str() {
        None if reply["ok"] == true => WireReply {
            status: 204,
            content_type: "application/json".into(),
            body: vec![],
            etag: None,
        },
        Some("not-found") => WireReply::error(404, "not-found"),
        _ => WireReply::error(409, "refused"),
    }
}

/// The owner's Dismiss: 204, 404 for an unknown id, 409 for an item only resolving clears.
fn dismiss(store: &Notifications, id: &str) -> WireReply {
    match store.dismiss(id) {
        Ok(()) => WireReply {
            status: 204,
            content_type: "application/json".into(),
            body: vec![],
            etag: None,
        },
        Err(_)
            if store
                .list()
                .iter()
                .any(|n| n.id == id && n.kind == Kind::NeedsOwner) =>
        {
            WireReply::error(409, "needs-owner")
        }
        Err(_) => WireReply::error(404, "not-found"),
    }
}

/// `id` is `Some` for the dismiss path.
pub(super) async fn route(
    shared: &Arc<Shared>,
    method: &str,
    id: Option<&str>,
    client: Option<&TrustedClient>,
) -> WireReply {
    let allowed = if id.is_some() { "POST" } else { "GET" };
    if method != allowed {
        return WireReply::error(405, "method-not-allowed");
    }
    if !paired(shared, client).await {
        return WireReply::error(403, "not-paired");
    }
    match id {
        Some(id) => {
            let (shared, id) = (shared.clone(), id.to_owned());
            super::blocking(move || dismiss(&shared.notifications, &id)).await
        }
        None => {
            let asks = super::ask_control::readable(shared, client).await;
            WireReply::json(200, &present(&shared.notifications.list(), &asks))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::notifications::Action;
    use super::*;

    fn item(id: &str, updated: u64) -> Notification {
        Notification {
            id: id.into(),
            key: format!("k-{id}"),
            kind: Kind::Event,
            severity: Severity::Warning,
            category: None,
            title: "Update ready".into(),
            body: "Version 2".into(),
            action: None,
            created: 1,
            updated,
            count: 1,
            resolved: false,
            presented: false,
            dismissed: false,
        }
    }

    fn ids(value: &Value) -> Vec<&str> {
        value["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn try_takes_its_arguments_from_the_open_item_only() {
        assert_eq!(try_id("/mygs/v1/notifications/abc/try"), Some("abc"));
        assert_eq!(try_id("/mygs/v1/notifications/a/b/try"), None);
        assert_eq!(try_id("/mygs/v1/notifications/abc/dismiss"), None);
        let target = json!({"game": "g", "kind": "xbox"});
        let offer = Notification {
            action: Some(Action {
                kind: super::super::pad_notice::ACTION.into(),
                target: target.clone(),
            }),
            ..item("a", 1)
        };
        let other = Notification {
            action: Some(Action {
                kind: "open_game".into(),
                target: target.clone(),
            }),
            ..item("b", 1)
        };
        let gone = Notification {
            resolved: true,
            ..offer.clone()
        };
        assert_eq!(
            try_target(&[offer, other.clone()], "a"),
            target.as_object().cloned()
        );
        assert_eq!(try_target(&[other], "b"), None);
        assert_eq!(try_target(&[gone], "a"), None);
        assert_eq!(try_target(&[], "a"), None);
    }

    #[test]
    fn only_open_items_are_sent() {
        let mut resolved = item("r", 3);
        resolved.resolved = true;
        let mut dismissed = item("d", 2);
        (dismissed.resolved, dismissed.dismissed) = (true, true);
        let out = present(
            &[item("a", 4), resolved, dismissed, item("b", 1)],
            &HashMap::new(),
        );
        assert_eq!(ids(&out), ["a", "b"]);
    }

    #[test]
    fn the_store_order_is_newest_first_and_capped() {
        let dir = tempfile::tempdir().unwrap();
        let store = Notifications::open(&dir.path().join("n.json")).unwrap();
        for i in 0..60 {
            store.post(
                &format!("k{i}"),
                Kind::Event,
                Severity::Info,
                "T",
                "B",
                None,
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let out = present(&store.list(), &HashMap::new());
        let items = out["items"].as_array().unwrap();
        assert_eq!(items.len(), LIMIT);
        let times: Vec<u64> = items
            .iter()
            .map(|i| i["updated"].as_u64().unwrap())
            .collect();
        assert!(times.windows(2).all(|w| w[0] >= w[1]));
        assert_eq!(items[0]["severity"], "info");
    }

    #[test]
    fn an_action_is_its_kind_only() {
        let mut a = item("a", 1);
        a.kind = Kind::NeedsOwner;
        a.action = Some(Action {
            kind: "extension_update".into(),
            target: json!({"id": "secret-target", "path": "/home/x"}),
        });
        let out = present(&[a, item("b", 0)], &HashMap::new());
        assert_eq!(out["items"][0]["action"], "extension_update");
        assert_eq!(out["items"][0]["kind"], "needs_owner");
        assert_eq!(out["items"][1]["action"], Value::Null);
        assert!(!out.to_string().contains("secret-target"));
    }

    #[test]
    fn a_question_is_sent_only_to_who_may_read_it() {
        let mut a = item("a", 1);
        a.key = "ask:q1".into();
        a.action = Some(Action {
            kind: "ask".into(),
            target: json!("q1"),
        });
        assert!(ids(&present(std::slice::from_ref(&a), &HashMap::new())).is_empty());
        let other = present(
            std::slice::from_ref(&a),
            &HashMap::from([("q1".to_owned(), false)]),
        );
        assert_eq!(other["items"][0]["action"], "ask");
        let out = present(
            &[a, item("b", 0)],
            &HashMap::from([("q1".to_owned(), true)]),
        );
        assert_eq!(out["items"][0]["action"], "ask");
        assert_eq!(ids(&out), ["a", "b"]);
        assert_eq!(out["items"][0]["ask"], "q1");
        assert!(out["items"][1].get("ask").is_none());
    }

    #[test]
    fn dismiss_follows_the_owner_rules() {
        let dir = tempfile::tempdir().unwrap();
        let store = Notifications::open(&dir.path().join("n.json")).unwrap();
        let event = store.post("e", Kind::Event, Severity::Info, "T", "B", None);
        let owner = store.post("o", Kind::NeedsOwner, Severity::Info, "T", "B", None);
        assert_eq!(dismiss(&store, &event.id).status, 204);
        assert!(store.dismissed("e"));
        assert_eq!(dismiss(&store, "missing").status, 404);
        assert_eq!(dismiss(&store, &owner.id).status, 409);
        assert_eq!(
            ids(&present(&store.list(), &HashMap::new())),
            [owner.id.as_str()]
        );
        assert_eq!(dismiss_id(&format!("{PATH}/abc/dismiss")), Some("abc"));
        assert_eq!(dismiss_id(&format!("{PATH}//dismiss")), None);
        assert_eq!(dismiss_id(&format!("{PATH}/a/b/dismiss")), None);
        assert_eq!(dismiss_id(PATH), None);
    }

    #[test]
    fn a_job_body_is_not_sent() {
        let mut job = item("j", 2);
        job.key = "job:x:stalled".into();
        job.body = "legendary exited 1: token expired".into();
        let out = present(&[job, item("e", 1)], &HashMap::new());
        assert_eq!(out["items"][0]["body"], "");
        assert_eq!(out["items"][1]["body"], "Version 2");
    }

    #[test]
    fn an_item_with_a_path_is_left_out() {
        assert!(has_path("Failed at /home/player/game"));
        assert!(has_path("saved to ~/Games"));
        assert!(has_path("file=\"/tmp/x\""));
        assert!(!has_path("Paused / resumed 1/2 and/or"));
        let mut title = item("t", 3);
        title.title = "/opt/game missing".into();
        let mut body = item("b", 2);
        body.body = "Could not open (/var/lib/x)".into();
        assert_eq!(
            ids(&present(&[title, body, item("ok", 1)], &HashMap::new())),
            ["ok"]
        );
    }
}
