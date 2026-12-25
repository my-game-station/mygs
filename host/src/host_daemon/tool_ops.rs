//! Compatibility tool releases, installs, jobs, removal and storage.

use super::stores::{host, text, token};
use super::{Shared, blocking, lock};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub(super) fn schedule_tool_updates(shared: &Arc<Shared>) {
    let manager = shared.stores.tools.clone();
    static LAST: OnceLock<Mutex<BTreeMap<PathBuf, Instant>>> = OnceLock::new();
    let mut last = lock(LAST.get_or_init(Default::default));
    let now = Instant::now();
    if last
        .get(manager.root())
        .is_some_and(|checked| now.duration_since(*checked) < Duration::from_secs(900))
    {
        return;
    }
    last.insert(manager.root().to_owned(), now);
    let quiet = shared.hosting.quiet.clone();
    tokio::spawn(async move {
        quiet.wait().await;
        let _ = manager.queue_automatic_updates().await;
    });
}

/// Legendary is packaged with MyGS, never a user-managed runtime.
fn ensure_user_runtime(op: &str, p: &Value) -> Result<()> {
    if matches!(
        op,
        "compatibility.runtime-releases" | "compatibility.runtime-install"
    ) {
        ensure!(
            p["kind"] != "legendary",
            "Epic Games support is included with MyGS and updated with the app"
        );
    }
    if op == "compatibility.runtime-remove" {
        ensure!(
            p["id"] != "legendary",
            "Epic Games support is included with MyGS"
        );
    }
    Ok(())
}

async fn runtime_dispatch(shared: &Arc<Shared>, op: &str, p: &Value) -> Result<Value> {
    ensure_user_runtime(op, p)?;
    let manager = shared.stores.tools.clone();
    match op {
        "compatibility.runtime-suggestion" => {
            let family = p["family"].as_str().unwrap_or_default();
            let kind = match mygs_runners::family_by_id(family) {
                Some(family) => family.kind.as_str(),
                None if family == "wine-ge" => "wine",
                None => return Ok(json!({"alternative":null})),
            };
            let failed = p["failedVersion"].as_str().unwrap_or_default();
            let alternative = manager
                .releases(kind)
                .await?
                .into_iter()
                .find(|release| release.version != failed)
                .map(|release| json!({"kind":kind,"version":release.version,"name":release.name}));
            Ok(json!({"alternative":alternative}))
        }
        "compatibility.runtime-releases" => {
            Ok(json!({"releases": manager.releases(token(p, "kind")?).await?}))
        }
        "compatibility.runtime-install" => {
            manager
                .start_install(token(p, "kind")?, token(p, "version")?)
                .await
        }
        "compatibility.runtime-jobs" => {
            manager.initialize().await?;
            schedule_tool_updates(shared);
            let root = shared.stores.root.clone();
            let usage = manager.clone();
            let (proton_use, older_tools) = blocking(move || {
                // Older tools are extra: a failure there never blanks the Proton page.
                let older = usage.older_tools(&root).unwrap_or_else(|error| {
                    log_older_tools_failure(&error);
                    vec![]
                });
                Ok::<_, anyhow::Error>((usage.proton_use(&root)?, older))
            })
            .await?;
            Ok(
                json!({"jobs": manager.tool_jobs()?, "installed": manager.installed()?, "components":manager.installed_components()?, "protonUse": proton_use, "olderTools": older_tools}),
            )
        }
        "compatibility.runtime-pause"
        | "compatibility.runtime-resume"
        | "compatibility.runtime-cancel" => {
            let operation = op.trim_start_matches("compatibility.runtime-");
            super::job_control::manage_tool_job(
                &shared.stores.registry,
                operation,
                token(p, "jobId")?,
            )
            .await?;
            Ok(json!({"ok":true}))
        }
        "compatibility.runtime-remove" => {
            let id = token(p, "id")?.to_owned();
            let settings = shared.stores.root().to_path_buf();
            // The owner confirmed the pinned games by name; they go back to Default.
            let unpin = p["unpin"] == true;
            tokio::task::spawn_blocking(move || manager.remove_as_owner(&id, &settings, unpin))
                .await??;
            Ok(json!({"ok": true}))
        }
        _ => bail!("Unknown compatibility runtime operation"),
    }
}

/// The compatibility operations that use the tool manager. Settings files stay with the app.
pub(super) async fn compatibility_dispatch(
    shared: &Arc<Shared>,
    op: &str,
    p: &Value,
) -> Result<Value> {
    ensure!(
        host(p) == "local",
        "Manage compatibility tools on their host"
    );
    match op {
        "compatibility.components.remove" => {
            let manager = shared.stores.tools.clone();
            manager.remove_component(
                token(p, "id")?,
                &mygs_runners::EnvironmentStore::from_home()?,
                shared.stores.root(),
            )?;
            Ok(json!({"ok":true}))
        }
        "compatibility.storage" => {
            let manager = shared.stores.tools.clone();
            Ok(
                json!({"items":tokio::task::spawn_blocking(move||manager.storage_inventory()).await??}),
            )
        }
        "compatibility.storage.remove" => {
            ensure!(p["confirmed"] == true, "Review and confirm storage removal");
            let manager = shared.stores.tools.clone();
            let id = text(p, "storageId")?.to_owned();
            tokio::task::spawn_blocking(move || manager.remove_storage(&id)).await??;
            Ok(json!({"ok":true}))
        }
        op if op.starts_with("compatibility.runtime-") => runtime_dispatch(shared, op, p).await,
        _ => bail!("Unknown compatibility action"),
    }
}

/// Log a failed older-tools listing once per message, redacted.
fn log_older_tools_failure(error: &anyhow::Error) {
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let message = mygs_library::log::redact(&format!("{error:#}")).into_owned();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != message {
        mygs_library::log::line("runtimes", &format!("Older tools unavailable: {message}"));
        *last = message;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_epic_support_is_not_a_user_managed_runtime() {
        for (op, payload) in [
            (
                "compatibility.runtime-releases",
                json!({"kind":"legendary"}),
            ),
            (
                "compatibility.runtime-install",
                json!({"kind":"legendary","version":"0.21.1"}),
            ),
            ("compatibility.runtime-remove", json!({"id":"legendary"})),
        ] {
            let error = ensure_user_runtime(op, &payload).unwrap_err();
            assert!(error.to_string().contains("included with MyGS"));
        }
    }
}
