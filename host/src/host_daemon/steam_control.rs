//! Steam-specific control operations still used by launch and runtime setup.

use super::Shared;
use super::stores::host;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::sync::Arc;

pub(super) async fn dispatch(shared: &Arc<Shared>, op: &str, p: &Value) -> Result<Value> {
    ensure!(
        host(p) == "local",
        "Steam accounts and downloads are managed on this device only"
    );
    let operation = op.strip_prefix("steam.").context("Unknown Steam action")?;
    if operation.starts_with("runtime.") {
        return super::stores::steam_runtime(Arc::downgrade(shared), operation).await;
    }
    ensure!(
        matches!(operation, "status" | "game-policy.save" | "cloud.pending"),
        "Unknown Steam action"
    );
    if operation == "game-policy.save" {
        ensure!(
            !crate::operations::active(),
            "Finish or cancel native save migration before changing the game mode"
        );
    }
    let service = shared.stores.steam_service().await?;
    service.request(operation, p.clone()).await
}
