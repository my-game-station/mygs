//! Thin desktop adapter. Durable game operations belong to the owner host.
use anyhow::Result;
use serde_json::Value;
pub(crate) async fn dispatch(operation: &str, payload: &Value) -> Result<Value> {
    crate::bridge::management_operation(operation, payload).await
}
