//! `metadata.*` control ops: game information sources, their keys and a Test. Only on
//! `control.sock` (this host's own app); a key is never part of a reply.
use super::Shared;
use crate::metadata::{self, Keyring, Refusal, SecretService};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// A typed refusal (`errors.rs` shape): the code for the app, a plain sentence to show.
fn fail(code: Refusal) -> Value {
    let (category, message) = match code {
        "needs-key" => ("conflict", "Enter every key first."),
        "key-required" => ("unsupported", "Enter a key, or use Clear."),
        "invalid-key" => ("unsupported", "This key cannot be used."),
        "keyring-unavailable" => (
            "storage",
            "Keys cannot be saved: the desktop keyring is not available.",
        ),
        "settings-not-saved" => ("storage", "The setting could not be saved."),
        "invalid-order" => ("unsupported", "Name every source once."),
        "unknown-request" => return json!({"ok": false, "error": "unknown-request"}),
        _ => ("unsupported", "This request is not valid."),
    };
    json!({
        "ok": false,
        "message": message,
        "error": {"category": category, "code": code, "message": message},
    })
}

fn text<'a>(request: &'a Map<String, Value>, name: &str) -> Result<&'a str, Value> {
    request
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| fail("invalid-request"))
}

pub async fn handle(shared: &Arc<Shared>, kind: &str, request: &Map<String, Value>) -> Value {
    handle_with(shared, &SecretService, kind, request).await
}

async fn handle_with(
    shared: &Arc<Shared>,
    keyring: &dyn Keyring,
    kind: &str,
    request: &Map<String, Value>,
) -> Value {
    let store = &shared.metadata;
    let changed = |result: Result<metadata::Changed, Refusal>| async move {
        match result {
            Ok(pass) => {
                if pass {
                    request_pass(shared);
                }
                json!({"ok": true})
            }
            Err(code) => fail(code),
        }
    };
    let parsed = (|| -> Result<_, Value> {
        Ok(match kind {
            "metadata.status" => Op::Status,
            "metadata.set_key" => Op::SetKey(
                text(request, "source")?,
                text(request, "field")?,
                text(request, "value")?,
            ),
            "metadata.clear_key" => Op::ClearKey(text(request, "source")?, text(request, "field")?),
            "metadata.set_enabled" => Op::SetEnabled(
                text(request, "source")?,
                request
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| fail("invalid-request"))?,
            ),
            "metadata.test" => Op::Test(text(request, "source")?),
            "metadata.set_order" => Op::SetOrder(
                request
                    .get("order")
                    .and_then(Value::as_array)
                    .and_then(|ids| ids.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
                    .ok_or_else(|| fail("invalid-request"))?,
            ),
            _ => return Err(fail("unknown-request")),
        })
    })();
    match parsed {
        Err(reply) => reply,
        Ok(Op::Status) => {
            let mut reply = json!(store.status(keyring).await);
            reply["ok"] = json!(true);
            reply
        }
        Ok(Op::SetKey(source, field, value)) => {
            changed(store.set_key(keyring, source, field, value).await).await
        }
        Ok(Op::ClearKey(source, field)) => {
            changed(store.clear_key(keyring, source, field).await).await
        }
        Ok(Op::SetEnabled(source, enabled)) => {
            changed(store.set_enabled(keyring, source, enabled).await).await
        }
        Ok(Op::SetOrder(ids)) => changed(store.set_order(&ids).await).await,
        Ok(Op::Test(source)) => match store.test(keyring, metadata::live_fetch(), source).await {
            Ok(reply) => json!({"ok": true, "result": reply}),
            Err(code) => fail(code),
        },
    }
}

/// Wait before a new background pass, so the steps of one change (two keys, then the
/// switch) start one pass, not three.
const PASS_DEBOUNCE: std::time::Duration = std::time::Duration::from_secs(2);

/// Start a pass over the library after `PASS_DEBOUNCE`, unless a later change asked again.
fn request_pass(shared: &Arc<Shared>) {
    let ticket = shared.metadata.pass_ticket();
    let shared = shared.clone();
    tokio::spawn(async move {
        tokio::time::sleep(PASS_DEBOUNCE).await;
        if shared.metadata.pass_due(ticket) {
            shared.library.request_pass().await;
        }
    });
}

enum Op<'a> {
    Status,
    SetKey(&'a str, &'a str, &'a str),
    ClearKey(&'a str, &'a str),
    SetEnabled(&'a str, bool),
    Test(&'a str),
    SetOrder(Vec<&'a str>),
}
