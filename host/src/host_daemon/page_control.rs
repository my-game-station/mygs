//! `page.get`, `page.set`, `page.run` and `page.job` control ops (sheet 3.2): the served page of
//! a game, extension or store for the local owner.
use super::extensions::{busy, busy_reply, fail};
use super::{Shared, blocking};
use crate::host_library::{PageOf, PageOperation, PageWrite, Refusal, Viewer};
use mygs_extension::manifest::valid_id;
use mygs_store_contract::{ErrorCategory, StoreError, codes};
use serde_json::{Map, Value, json};
use std::sync::Arc;

pub(super) fn refused(r: Refusal) -> Value {
    let category = codes::category(r.code).unwrap_or(ErrorCategory::Internal);
    super::errors::typed_reply(
        &StoreError::new(category, r.code, &r.message),
        &r.message,
        None,
    )
}

/// Exactly one of `game` (64 lowercase hex), `extension` or `store`.
fn page_of(request: &Map<String, Value>) -> Option<PageOf<'_>> {
    let text = |k| request.get(k).map(Value::as_str);
    match (text("game"), text("extension"), text("store")) {
        (Some(Some(g)), None, None)
            if g.len() == 64 && g.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) =>
        {
            Some(PageOf::Game(g))
        }
        (None, Some(Some(e)), None) if valid_id(e) => Some(PageOf::Extension(e)),
        (None, None, Some(Some(s))) if mygs_store_contract::StoreId::new(s).is_ok() => {
            Some(PageOf::Store(s))
        }
        _ => None,
    }
}

/// `page.set`'s body (sheet 3.3 step 1).
fn page_write(request: &Map<String, Value>) -> Result<PageWrite, &'static str> {
    if Value::Object(request.clone()).to_string().len() > super::api::MAX_BODY {
        return Err("body-too-large");
    }
    let text = |k| request.get(k).and_then(Value::as_str).map(str::to_owned);
    match (text("section"), text("revision"), request.get("values")) {
        (Some(section), Some(revision), Some(Value::Object(values)))
            if (1..=128).contains(&values.len()) =>
        {
            Ok(PageWrite {
                section,
                revision,
                values: values.clone().into_iter().collect(),
            })
        }
        _ => Err("bad-body"),
    }
}

pub(super) async fn handle(
    shared: &Arc<Shared>,
    kind: &str,
    request: &Map<String, Value>,
) -> Value {
    if kind == "session.settings.apply" {
        return super::live_settings::apply(shared, request).await;
    }
    let Some(of) = page_of(request) else {
        return fail("bad-body");
    };
    let write = match kind {
        "page.set" => match page_write(request) {
            Ok(w) => Some(w),
            Err(code) => return fail(code),
        },
        "page.get" | "page.run" | "page.job" => None,
        _ => return fail("unknown-request"),
    };
    let item = match kind {
        "page.run" | "page.job" => match request.get("item").and_then(Value::as_str) {
            Some(item) => Some(item),
            None => return fail("bad-body"),
        },
        _ => None,
    };
    // Optional: a client that names no locale gets English (older clients).
    let locale = mygs_page::i18n::locale(request.get("locale").and_then(Value::as_str));
    let profile = shared.options.profile.clone();
    let clients = profile.join("clients");
    let owner = match blocking(move || super::local::local_identity(&profile)).await {
        Ok(owner) => owner,
        Err(e) => return fail(e),
    };
    let viewer = Viewer {
        client: &owner,
        paired: false,
    };
    let (operation, running, keys) = match (write, item) {
        (Some(write), _) => {
            // Extension page values (`device`, `machine`) are shared by every game.
            let running = match of {
                PageOf::Extension(_) if busy(shared).await => return busy_reply(),
                PageOf::Extension(_) | PageOf::Store(_) => None,
                PageOf::Game(_) => {
                    let probe = shared.clone();
                    Some(blocking(move || probe.run_state()).await)
                }
            };
            let keys: Vec<_> = write.values.keys().cloned().collect();
            (PageOperation::Set(write), running, keys)
        }
        (None, Some(item)) if kind == "page.job" => {
            return super::extension_jobs::start_job(shared, of, viewer, item)
                .await
                .map(|(job, mut page)| {
                    mygs_page::i18n::localize(&mut page, locale);
                    json!({"ok": true, "job": {"id": job.id}, "page": page})
                })
                .unwrap_or_else(refused);
        }
        (None, Some(item)) => (PageOperation::Run(item), None, Vec::new()),
        (None, None) => (PageOperation::Get, None, Vec::new()),
    };
    let result = shared
        .library
        .dispatch_page(
            Some(shared),
            of,
            viewer,
            &clients,
            operation,
            running.as_ref(),
        )
        .await;
    match result {
        Ok((message, mut page)) => {
            if let PageOf::Game(game) = of {
                let local = shared.local.snapshot();
                if local.process_running && local.id == game {
                    crate::host_library::decorate_live_page(
                        &mut page,
                        super::live_settings::producer_version(shared, game),
                    );
                }
            }
            let machine = keys.iter().any(|k| {
                mygs_page::validate::find(&page, k).and_then(|(_, i)| i.scope)
                    == Some(mygs_page::Scope::Machine)
            });
            if machine {
                shared.reload.notify_one();
            }
            mygs_page::i18n::localize(&mut page, locale);
            let mut reply = json!({"ok": true, "page": page});
            if let Some(message) = message {
                reply["message"] = json!(message);
            }
            reply
        }
        Err(refusal) => refused(refusal),
    }
}
