//! MyGS's own Settings as served pages (host-described UI, stage 1;
//! `mygs_library::settings_page`). The host builds each page from the registry and the
//! resolved values, locks what a paired device may not use, and checks every write against the
//! page as that viewer is served it.
//!
//! - Control socket (the local owner): `settings.page.list {form, locale?}`,
//!   `settings.page.get {page, form, facts?, deviceValues?, locale?}`,
//!   `settings.page.set {page, form, section, revision, id, value, facts?, deviceValues?, locale?}`.
//! - API (a paired device): `GET /mygs/v1/settings/pages`, `GET` and `PUT
//!   /mygs/v1/settings/pages/<page>`, the same fields in the body.
//!
//! A write of a host setting goes through `settings.set` (`store: "host"`); a device setting is
//! only checked and handed back (`store: "device"`) for the app to keep where it keeps it.
use super::Shared;
use super::wire::WireReply;
use crate::feature::TrustedClient;
use mygs_library::settings_page::{self, DeviceFacts, Form};
use mygs_library::settings_registry::Scope;
use mygs_page::Description;
use mygs_page::i18n::{self, Locale};
use mygs_page::reach::{self, RemoteViewer};
use serde_json::{Map, Value, json};
use std::sync::Arc;

const ROUTE: &str = "/mygs/v1/settings/pages";

/// A refusal: its code and HTTP status.
type Refused = (&'static str, u16);

fn status(code: &'static str) -> Refused {
    let status = match code {
        "owner-only" | "not-paired" => 403,
        "page-stale" => 409,
        "item-unknown" | "not-found" => 404,
        "storage" => 500,
        _ => 400,
    };
    (code, status)
}

/// A page id as the routes take it: `[a-z0-9_-]{1,32}`.
fn page_id(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
}

/// What a request names: the form, the device's facts and values, and the locale.
struct Asked {
    form: Form,
    facts: DeviceFacts,
    device: Map<String, Value>,
    locale: Locale,
}

fn asked(request: &Map<String, Value>) -> Result<Asked, Refused> {
    let bad = || status("bad-body");
    let form =
        serde_json::from_value(request.get("form").cloned().ok_or_else(bad)?).map_err(|_| bad())?;
    let facts = match request.get("facts") {
        None | Some(Value::Null) => DeviceFacts::default(),
        Some(facts) => serde_json::from_value(facts.clone()).map_err(|_| bad())?,
    };
    let device = match request.get("deviceValues") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(values)) => values.clone(),
        Some(_) => return Err(bad()),
    };
    let locale = match request.get("locale") {
        None | Some(Value::Null) => i18n::locale(None),
        Some(Value::String(tag)) if tag.len() <= 35 => i18n::locale(Some(tag)),
        Some(_) => return Err(bad()),
    };
    Ok(Asked {
        form,
        facts,
        device,
        locale,
    })
}

/// The page as `client` (`None`: the local owner) is served it, before localisation.
async fn build(
    shared: &Arc<Shared>,
    page: &str,
    asked: &Asked,
    client: Option<&TrustedClient>,
    host: &str,
) -> Result<Description, Refused> {
    let mut request = Map::new();
    request.insert("deviceValues".into(), Value::Object(asked.device.clone()));
    if let Some(client) = client {
        request.insert("deviceId".into(), json!(client.id));
    }
    let values = super::settings_control::resolved(shared, &request)
        .await
        .map_err(|_| status("bad-body"))?;
    let options = super::settings_control::options_for(shared).await;
    let mut d = settings_page::describe(page, asked.form, &asked.facts, &values, &options)
        .ok_or(status("not-found"))?;
    if client.is_some() {
        reach::for_remote(&mut d, &RemoteViewer { host });
        // A revision hashes the values, so one made before the lock would let a device guess them.
        mygs_page::revision::stamp(&mut d);
    }
    Ok(d)
}

fn served(mut page: Description, locale: Locale, host: &str) -> Value {
    i18n::localize(&mut page, locale);
    json!({"page": page, "host": host})
}

fn list(asked: &Asked) -> Value {
    let pages: Vec<Value> = settings_page::pages(asked.form)
        .into_iter()
        .map(|id| {
            let title = i18n::text(asked.locale, &format!("page.{id}")).unwrap_or(id);
            json!({"id": id, "title": title})
        })
        .collect();
    json!({"vocabulary": mygs_page::VOCABULARY, "pages": pages})
}

async fn get(
    shared: &Arc<Shared>,
    page: &str,
    request: &Map<String, Value>,
    client: Option<&TrustedClient>,
) -> Result<Value, Refused> {
    let asked = asked(request)?;
    let host = super::playing::host_name(shared).await;
    let d = build(shared, page, &asked, client, &host).await?;
    Ok(served(d, asked.locale, &host))
}

fn refused(code: &str, key: &str) {
    // The key only: a value may be a path or a command.
    mygs_library::log::line("settings", &format!("page write refused: {code} {key}"));
}

async fn set(
    shared: &Arc<Shared>,
    page: &str,
    request: &Map<String, Value>,
    client: Option<&TrustedClient>,
) -> Result<Value, Refused> {
    let mut asked = asked(request)?;
    let text = |key: &str| request.get(key).and_then(Value::as_str);
    let (Some(section), Some(revision), Some(id), Some(value)) = (
        text("section"),
        text("revision"),
        text("id"),
        request.get("value"),
    ) else {
        return Err(status("bad-body"));
    };
    let host = super::playing::host_name(shared).await;
    let d = build(shared, page, &asked, client, &host).await?;
    let viewer = client.map(|_| RemoteViewer { host: &host });
    let (def, typed) =
        settings_page::checked_write(&d, section, revision, id, value, viewer.as_ref())
            .inspect_err(|code| refused(code, id))
            .map_err(status)?;
    let store = if def.stored_at(Scope::Device) {
        asked.device.insert(def.key.clone(), typed.clone());
        "device"
    } else {
        let mut write = Map::new();
        write.insert("key".into(), json!(def.key));
        write.insert("scope".into(), json!("host"));
        write.insert("value".into(), typed.clone());
        let written = super::settings_control::handle(shared, "settings.set", &write).await;
        if written["ok"] != true {
            refused(written["error"].as_str().unwrap_or("settings.set"), id);
            // The page's check does not see every rule (a listen address, two equal ports).
            return Err(status(if written["code"] == "value-invalid" {
                "value-invalid"
            } else {
                "storage"
            }));
        }
        "host"
    };
    let d = build(shared, page, &asked, client, &host).await?;
    let mut reply = served(d, asked.locale, &host);
    reply["store"] = json!(store);
    reply["value"] = typed;
    Ok(reply)
}

/// The `settings.page.*` control ops (the local owner).
pub(super) async fn handle(
    shared: &Arc<Shared>,
    kind: &str,
    request: &Map<String, Value>,
) -> Value {
    let page = request
        .get("page")
        .and_then(Value::as_str)
        .filter(|p| page_id(p));
    let result = match (kind, page) {
        ("settings.page.list", _) => asked(request).map(|asked| list(&asked)),
        ("settings.page.get", Some(page)) => get(shared, page, request, None).await,
        ("settings.page.set", Some(page)) => set(shared, page, request, None).await,
        ("settings.page.get" | "settings.page.set", None) => Err(status("bad-body")),
        _ => Err(status("unknown-request")),
    };
    match result {
        Ok(mut reply) => {
            reply["ok"] = json!(true);
            reply
        }
        Err((code, _)) => json!({"ok": false, "error": code}),
    }
}

/// The `/mygs/v1/settings/pages` routes (a paired device); `None` for another path.
pub(super) async fn api(
    shared: &Arc<Shared>,
    method: &str,
    path: &str,
    client: Option<&TrustedClient>,
    body: Option<&Value>,
) -> Option<WireReply> {
    let rest = path.strip_prefix(ROUTE)?;
    let page = match rest.strip_prefix('/') {
        Some(page) => Some(page),
        None if rest.is_empty() => None,
        None => return None,
    };
    let empty = Map::new();
    let result = match (client, body) {
        (None, _) => Err(status("not-paired")),
        (_, Some(b)) if b.to_string().len() > super::api::MAX_BODY => Err(("body-too-large", 413)),
        (_, Some(b)) if !b.is_object() => Err(status("bad-body")),
        (Some(client), body) => {
            let request = body.and_then(Value::as_object).unwrap_or(&empty);
            match (method, page) {
                (_, Some(page)) if !page_id(page) => Err(status("not-found")),
                ("GET", None) => asked(request).map(|asked| list(&asked)),
                ("GET", Some(page)) => get(shared, page, request, Some(client)).await,
                ("PUT", Some(page)) => set(shared, page, request, Some(client)).await,
                _ => Err(("method-not-allowed", 405)),
            }
        }
    };
    Some(match result {
        Ok(reply) => WireReply::json(200, &reply),
        Err((code, status)) => WireReply::error(status, code),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_ids_are_short_lowercase_words() {
        assert!(page_id("streaming") && page_id("host-output") && page_id("a_1"));
        for bad in ["", "../x", "Streaming", &"a".repeat(33), "a/b"] {
            assert!(!page_id(bad), "{bad}");
        }
    }
}
