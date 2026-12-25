//! Owner-local IPC adapter. The host supervises installers and owns their journal.
use anyhow::{Result, bail, ensure};
use serde_json::Value;

pub(crate) fn request(op: &str, payload: &Value) -> Result<Value> {
    let mut request = payload
        .as_object()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Object required"))?;
    ensure!(
        request.get("hostId").is_none_or(|v| v == "local"),
        "Manage local games on their host"
    );
    request.remove("hostId");
    let fields: &[&str] = match op {
        "local.list" => &[],
        "local.disc.list" => &[],
        "local.disc.mount" => &["image", "confirmed"],
        "local.disc.unmount" => &["mountId", "confirmed"],
        "local.add" => &[
            "name",
            "executable",
            "cwd",
            "args",
            "platform",
            "environmentId",
        ],
        "local.inspect" | "local.fix_executable" => &["path"],
        "local.update" => &[
            "gameId",
            "name",
            "executable",
            "cwd",
            "args",
            "platform",
            "environmentId",
        ],
        "identity.search" => &["query", "gameId"],
        "identity.about" => &["name", "year"],
        "identity.art" => &["gameId", "source", "id"],
        "identity.set" => &[
            "gameId",
            "source",
            "id",
            "name",
            "cover",
            "background",
            "logo",
        ],
        "identity.edit" => &[
            "gameId",
            "name",
            "cover",
            "background",
            "logo",
            "cover_file",
            "background_file",
            "logo_file",
            "reset",
        ],
        "local.remove" => &["gameId"],
        "local.installer.begin" => &["name", "gameId", "source", "runnerId", "environmentId"],
        "local.installer.status" | "local.installer.cancel" => &["sessionId"],
        "local.installer.finish" => &["sessionId", "name", "executable", "cwd", "args"],
        "local.installer.media" => &["sessionId", "path"],
        _ => bail!("Unknown local game action"),
    };
    ensure!(
        request.keys().all(|key| fields.contains(&key.as_str())),
        "Unknown local game field"
    );
    // `source` is an installer path only for the installer; identity ops name a source id.
    let paths: &[&str] = if op == "local.installer.begin" {
        &["source"]
    } else {
        &[]
    };
    let owned = [
        "executable",
        "cwd",
        "path",
        "image",
        "cover_file",
        "background_file",
        "logo_file",
    ];
    for key in paths.iter().chain(owned.iter()).copied() {
        if let Some(value) = request.get(key) {
            let path = value
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("Invalid path"))?;
            ensure!(
                path.starts_with('/')
                    && path.len() <= 4096
                    && !path.contains('\0')
                    && !std::path::Path::new(path)
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir)),
                "Choose an absolute path"
            );
        }
    }
    for key in [
        "gameId",
        "sessionId",
        "environmentId",
        "runnerId",
        "mountId",
    ] {
        if let Some(value) = request.get(key) {
            // An edit's "New environment": the host clears the old one on an explicit null.
            if value.is_null() && key == "environmentId" && op == "local.update" {
                continue;
            }
            let id = value
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("Invalid identity"))?;
            ensure!(
                !id.is_empty()
                    && id.len() <= 128
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
                "Invalid identity"
            );
        }
    }
    if let Some(args) = request.get("args") {
        ensure!(
            args.as_array().is_some_and(|args| args.len() <= 256
                && args.iter().all(|v| v
                    .as_str()
                    .is_some_and(|s| s.len() <= 8192 && !s.contains('\0')))),
            "Arguments must be a list"
        );
    }
    Ok(Value::Object(request))
}
pub(crate) async fn dispatch(op: &str, payload: &Value) -> Result<Value> {
    crate::bridge::control(request(op, payload)?, op).await
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn wizard_operations_keep_their_fields() {
        assert!(request("local.inspect", &json!({"path":"/games/a.AppImage"})).is_ok());
        assert!(request("local.inspect", &json!({"path":"games/a"})).is_err());
        assert!(request("local.fix_executable", &json!({"path":"/g/../a"})).is_err());
        assert!(
            request(
                "identity.set",
                &json!({"gameId":"a1","source":"igdb","id":"1029"})
            )
            .is_ok()
        );
        assert!(
            request(
                "identity.edit",
                &json!({"gameId":"a1","cover_file":"/i/c.png"})
            )
            .is_ok()
        );
        assert!(
            request(
                "identity.edit",
                &json!({"gameId":"a1","cover_file":"c.png"})
            )
            .is_err()
        );
        assert!(
            request(
                "identity.set",
                &json!({"gameId":"a1","source":"igdb","id":"1","logo":null})
            )
            .is_ok()
        );
        assert!(
            request(
                "identity.edit",
                &json!({"gameId":"a1","logo_file":"/i/l.png"})
            )
            .is_ok()
        );
        assert!(request("identity.edit", &json!({"gameId":"a1","logo_file":"l.png"})).is_err());
        assert!(request("identity.search", &json!({"query":"zelda","command":"sh"})).is_err());
        assert!(request("local.update", &json!({"gameId":"a1","args":["--x"]})).is_ok());
        assert_eq!(
            request("local.update", &json!({"gameId":"a1","environmentId":null})).unwrap(),
            json!({"gameId":"a1","environmentId":null})
        );
        assert!(request("local.add", &json!({"environmentId":null})).is_err());
        assert!(request("local.update", &json!({"gameId":null})).is_err());
    }
    #[test]
    fn only_local_paths_and_known_operations_reach_the_host() {
        assert!(
            request(
                "local.installer.begin",
                &json!({"hostId":"remote","source":"/media/setup.exe"})
            )
            .is_err()
        );
        assert!(
            request(
                "local.installer.begin",
                &json!({"source":"/media/../setup.exe"})
            )
            .is_err()
        );
        assert!(
            request(
                "local.installer.begin",
                &json!({"source":"/media/setup.exe","command":"sh"})
            )
            .is_err()
        );
        assert!(request("local.add", &json!({"args":["a",2]})).is_err());
        assert_eq!(
            request(
                "local.installer.media",
                &json!({"hostId":"local","sessionId":"fixture","path":"/media/disc2"})
            )
            .unwrap(),
            json!({"sessionId":"fixture","path":"/media/disc2"})
        );
    }
}
