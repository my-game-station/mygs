//! Configuration export and import through an extension's page (`page.get`, `page.set`).
use super::{control, export_private_limited, private_read};
use anyhow::{Result, ensure};
use serde_json::{Map, Value, json};
use std::path::Path;

fn sections(reply: &Value) -> &[Value] {
    reply["page"]["sections"].as_array().map_or(&[], |v| v)
}

pub(super) async fn export_configuration(id: &str, path: &Path) -> Result<Value> {
    let reply = control(json!({"extension": id}), "page.get").await?;
    let mut values = Map::new();
    for item in sections(&reply)
        .iter()
        .flat_map(|s| s["items"].as_array().into_iter().flatten())
    {
        // Defaults are not preferences; only what the user set is exported.
        if matches!(item["from"].as_str(), Some("device" | "machine"))
            && let Some(key) = item["id"].as_str()
        {
            values.insert(key.into(), item["value"].clone());
        }
    }
    let file = json!({"extension": id, "values": values});
    // Reuse the hardened exporter: absolute path, no symlink ancestors,
    // user-owned non-world-writable parent, never clobbers an existing file.
    export_private_limited(path, &serde_json::to_vec_pretty(&file)?, 1024 * 1024)?;
    Ok(json!({"ok": true}))
}

pub(super) async fn import_configuration(id: &str, path: &Path) -> Result<Value> {
    let file: Value = serde_json::from_slice(&private_read(path, 1024 * 1024)?)?;
    ensure!(
        file["extension"] == id,
        "configuration belongs to another emulator"
    );
    let wanted = file["values"]
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("configuration must hold values"))?;
    let page = control(json!({"extension": id}), "page.get").await?;
    let mut last = json!({"ok": true});
    for section in sections(&page) {
        let values: Map<String, Value> = section["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| {
                let key = i["id"].as_str()?;
                Some((key.to_owned(), wanted.get(key)?.clone()))
            })
            .collect();
        if values.is_empty() {
            continue;
        }
        last = control(
            json!({"extension": id, "section": section["id"], "revision": section["revision"], "values": values}),
            "page.set",
        )
        .await?;
    }
    Ok(last)
}
