//! `setup.step {store, kind, job?}`: one poll of a step of a game's setup plan
//! (`host_library::setup_plan`). The first call starts the step and answers its job; the
//! client calls again with that job about once a second until `done`. The step's job is a
//! host job: closing the window or stopping the flow leaves it running in Downloads.
use super::Shared;
use super::store_content::{Added, Reason};
use anyhow::{Context, Result};
use mygs_store_contract::{ErrorCategory, StoreError, codes};
use serde_json::{Map, Value, json};
use std::sync::Arc;

pub async fn handle(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    super::store_ops::reply(step(shared, request).await)
}

async fn step(shared: &Arc<Shared>, request: &Map<String, Value>) -> Result<Value> {
    let text = |key: &str| request.get(key).and_then(Value::as_str);
    let store = text("store").context("Choose a store")?.to_owned();
    mygs_store_contract::StoreId::new(store.as_str()).map_err(anyhow::Error::from)?;
    let job = text("job").map(str::to_owned);
    match text("kind") {
        Some("add_store") => {
            let added = Added::of(shared)?;
            // The desktop's sign-in runs this step too when it downloads a store's support.
            let reason = if text("reason") == Some("sign-in") {
                Reason::SignIn
            } else {
                Reason::GameSetup
            };
            let reply =
                super::blocking(move || added.setup_step(&store, job.as_deref(), reason)).await?;
            if reply["done"] == true {
                super::stores::reload_library(shared, "stores-changed").await;
            }
            Ok(reply)
        }
        // Steam's support is its standalone core, set up by `steam.runtime.*`.
        Some("support") if store == crate::resolver::STEAM_STORE => {
            let weak = Arc::downgrade(shared);
            let operation = if job.is_some() {
                "runtime.status"
            } else {
                "runtime.setup"
            };
            let reply = steam_support(super::stores::steam_runtime(weak, operation).await?)?;
            if reply["done"] == true {
                // Launch details point at the core's Steam client: rebuild them now it exists.
                if let Err(error) = super::stores::sync_steam(shared).await {
                    super::stores::log_sync_failure("steam", &error);
                }
                super::stores::reload_library(shared, "stores-changed").await;
            }
            Ok(reply)
        }
        _ => anyhow::bail!("Unknown setup step"),
    }
}

/// The step's state from the Steam support status (`runtime_setup` snapshot).
fn steam_support(status: Value) -> Result<Value> {
    if status["state"] == "ready" {
        return Ok(json!({"done": true}));
    }
    let job = &status["job"];
    if status["state"] == "unavailable"
        || ["failed", "cancelled"].contains(&job["state"].as_str().unwrap_or_default())
    {
        return Err(StoreError::new(
            ErrorCategory::Conflict,
            codes::RUNTIME_REQUIRED,
            "Steam support could not be set up; see Downloads",
        )
        .into());
    }
    Ok(json!({
        "done": false,
        "job": job["id"].as_str().unwrap_or("steam-core"),
        // The support job counts in percent.
        "progress": job["progress"].as_f64().map(|percent| percent / 100.),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_support_is_done_when_ready_and_fails_with_its_job() {
        assert_eq!(
            steam_support(json!({"state":"ready"})).unwrap()["done"],
            true
        );
        let running = steam_support(json!({"state":"setting_up",
            "job":{"id":"steam-core-1","state":"running","progress":40.0}}))
        .unwrap();
        assert_eq!(
            running,
            json!({"done":false,"job":"steam-core-1","progress":0.4})
        );
        for failed in [
            json!({"state":"setup_required","job":{"id":"j","state":"failed"}}),
            json!({"state":"setup_required","job":{"id":"j","state":"cancelled"}}),
            json!({"state":"unavailable","job":null}),
        ] {
            let error = steam_support(failed).unwrap_err();
            assert_eq!(
                error.downcast_ref::<StoreError>().unwrap().code,
                codes::RUNTIME_REQUIRED
            );
        }
    }
}
