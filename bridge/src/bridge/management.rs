//! Host management operations (owner operations the host runs, such as Steam environment
//! preparation) and the idle checks the bridge makes before sign-in, profile and exit changes.
use super::*;

pub(super) fn retained_steam_runtime(
    config: &mygs_runners::CompatibilityConfig,
    hint: &Value,
) -> Option<mygs_runners::CompatibilityConfig> {
    if hint["runnerKind"] != "proton" || hint["runnerProvenance"] != "selected-installation-recipe"
    {
        return None;
    }
    let requested = PathBuf::from(hint["runnerPath"].as_str()?);
    if !requested.is_absolute() {
        return None;
    }
    let path = requested.canonicalize().ok()?;
    if !path.file_name().is_some_and(|name| name == "proton")
        || !path
            .metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    {
        return None;
    }
    let mut retained = config.clone();
    if !retained.custom_runner_paths.contains(&path) {
        retained.custom_runner_paths.push(path.clone());
    }
    let catalogue = retained.catalogue().ok()?;
    let runner = catalogue.iter().find(|runner| {
        runner.kind == mygs_runners::RunnerKind::Proton
            && runner
                .path
                .canonicalize()
                .is_ok_and(|candidate| candidate == path)
    })?;
    retained.default_runner = runner.kind;
    retained.family = runner.family.clone();
    retained.version = path.to_string_lossy().into_owned();
    Some(retained)
}

/// A preparation hint enriches settings only when a local host is already available.
/// This path never starts a host, restores a Steam session or blocks settings on IPC.
pub(super) async fn optional_steam_preparation(payload: &Value) -> Value {
    if host(payload) != "local" {
        return Value::Null;
    }
    let available = runtime()
        .ok()
        .and_then(|path| std::fs::symlink_metadata(path.join("control.sock")).ok())
        .is_some_and(|metadata| metadata.file_type().is_socket());
    if !available {
        return Value::Null;
    }
    control_within(
        json!({"operation":"steam.preparation","payload":payload}),
        "management-operation",
        Duration::from_millis(500),
    )
    .await
    .ok()
    .and_then(|reply| reply.get("result").cloned())
    .unwrap_or(Value::Null)
}

pub(crate) async fn management_operation(operation: &str, payload: &Value) -> Result<Value> {
    ensure!(
        host(payload) == "local",
        "Manage this operation on its host"
    );
    if !runtime()?.join("control.sock").try_exists()? {
        start_backend().await?;
    }
    let reply = control_within(
        json!({"operation":operation,"payload":payload}),
        "management-operation",
        Duration::from_secs(240),
    )
    .await?;
    reply
        .get("result")
        .cloned()
        .context("Management reply is incomplete")
}
pub(crate) async fn require_idle_host() -> Result<()> {
    use crate::lifecycle::Failure;
    if management_active()
        .await
        .map_err(|e| Failure::HostShutdown.cause(e))?
    {
        return Err(Failure::ManagementActive.into());
    }
    Ok(())
}

/// Why MyGS cannot restart now: a game runs here or for another device, or a download runs.
pub(crate) async fn restart_blocked() -> Result<Option<&'static str>> {
    let status = profile_status().await?;
    // No host answers and none is there: nothing runs.
    let jobs = if status["state"].is_null() {
        json!({})
    } else {
        control_within(json!({}), "jobs.list", Duration::from_secs(3)).await?
    };
    Ok(restart_block(&status, &jobs))
}

fn restart_block(status: &Value, jobs: &Value) -> Option<&'static str> {
    let game = [
        "local_game_running",
        "local_game_preparing",
        "stream_game_running",
    ];
    if game.iter().any(|key| status[key] == true) {
        return Some("update-game-runs");
    }
    let mut jobs = jobs["jobs"].as_array().into_iter().flatten();
    if jobs.any(|job| job["phase"]["state"] == "running") {
        return Some("update-downloads-run");
    }
    (status["management_operations_active"] == true)
        .then_some(crate::lifecycle::Failure::ManagementActive.code())
}

#[test]
fn a_restart_waits_for_games_and_running_downloads() {
    let jobs = |state: &str| json!({"jobs": [{"phase": {"state": state}}]});
    let idle = json!({"state": "Ready", "local_game_running": false,
        "management_operations_active": false});
    for state in ["queued", "paused_by_user", "completed", "failed"] {
        assert_eq!(restart_block(&idle, &jobs(state)), None, "{state}");
    }
    let running = Some("update-downloads-run");
    assert_eq!(restart_block(&idle, &jobs("running")), running);
    let busy = json!({"management_operations_active": true});
    assert_eq!(restart_block(&busy, &json!({})), Some("management-active"));
    for key in [
        "local_game_running",
        "local_game_preparing",
        "stream_game_running",
    ] {
        let blocked = restart_block(&json!({key: true}), &json!({}));
        assert_eq!(blocked, Some("update-game-runs"), "{key}");
    }
}

pub(crate) async fn stop_for_exit() -> Result<()> {
    bounded_host_stop(crate::host_service::stop(BACKEND_STOP)).await
}

// Include lifecycle lock contention and the final service-manager call in the budget.
async fn bounded_host_stop(stop: impl Future<Output = Result<()>>) -> Result<()> {
    tokio::time::timeout(BACKEND_STOP, stop)
        .await
        .map_err(anyhow::Error::from)
        .and_then(|result| result)
        .map_err(|e| crate::lifecycle::Failure::HostShutdown.cause(e).into())
}

#[tokio::test(start_paused = true)]
async fn host_stop_failure_and_timeout_keep_their_typed_error() {
    for error in [
        bounded_host_stop(async { bail!("fixture stop refused") })
            .await
            .unwrap_err(),
        bounded_host_stop(std::future::pending()).await.unwrap_err(),
    ] {
        let value = error_value(&error);
        assert_eq!(value["code"], "host-shutdown-failed");
        assert_eq!(value["category"], "temporary");
    }
}

pub(super) async fn management_active() -> Result<bool> {
    profile_status().await?["management_operations_active"]
        .as_bool()
        .context("Could not verify management operations are idle")
}
pub(super) async fn profile_status() -> Result<Value> {
    match control_within(json!({}), "status", Duration::from_secs(3)).await {
        Ok(status) => Ok(status),
        Err(error) => {
            let path = runtime()?.join("control.sock");
            if !path.try_exists()? {
                Ok(json!({"management_operations_active":false}))
            } else {
                Err(error).context("Could not verify that the host is idle")
            }
        }
    }
}
