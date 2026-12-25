//! The in-process bridge: the same actions (`mygs_bridge::ACTIONS`) and the same code as the
//! Tauri app's `mygs_call`, without a web view in between.
use mygs_bridge::file_chooser::{self, Pick};
use mygs_bridge::{ACTIONS, app, bridge, desktop_notifications as notify, diagnostics};
use serde_json::{Value, json};

/// Actions the window answers itself (the Tauri app's `mygs_call` arms); not built here yet.
pub const WINDOW_ACTIONS: &[&str] = &[
    "app.ready",
    "window.show",
    "window.fullscreen",
    "app.exit",
    "app.exit-acknowledge",
];

fn choose(
    payload: &Value,
    export: bool,
    pick: impl FnOnce(Pick, &str) -> Result<Option<std::path::PathBuf>, &'static str>,
) -> Result<Value, String> {
    if export {
        return app::export_diagnostics(payload, || {
            pick(
                Pick::Save {
                    name: "mygs-diagnostics.json",
                    json: true,
                },
                "Save diagnostics",
            )
        });
    }
    let (kind, title) = match payload["mode"].as_str() {
        Some("folder") => (Pick::Folder, "Choose folder"),
        Some("save") => (
            Pick::Save {
                name: "mygs-configuration.json",
                json: true,
            },
            "Save configuration",
        ),
        _ => (
            Pick::Open {
                extensions: payload["extensions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e.as_str().map(str::to_owned))
                    .collect(),
                all_files: payload["allFiles"].as_str().unwrap_or("All files").into(),
            },
            "Open file",
        ),
    };
    let path = pick(kind, title)?;
    let path = path
        .as_ref()
        .map(|p| p.to_str().ok_or("file_picker_invalid_path"))
        .transpose()?;
    Ok(json!({"path":path}))
}

/// One client action. A failure is the desktop's error value: a typed `{message, code,
/// category}` when the bridge gave one, else the message as a string.
pub async fn call(operation: &str, payload: Value) -> Result<Value, Value> {
    // The gallery polls the app's tasks for their scrolls: no call may leave from there.
    #[cfg(test)]
    if crate::gallery::drawing() {
        return std::future::pending().await;
    }
    call_with_tray(operation, payload, crate::tray_process::visible).await
}

async fn call_with_tray(
    operation: &str,
    payload: Value,
    tray_visible: impl FnOnce() -> bool,
) -> Result<Value, Value> {
    if !ACTIONS.contains(&operation) {
        return Err(json!("Unknown MyGS action"));
    }
    // The Tauri app's `notifications.desktop`: shown while the window is away; a click
    // brings it back from the tray.
    if operation == "notifications.desktop" {
        let notes = payload["notifications"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let count = notes.len();
        let shown = notify::show_all(notes).await;
        if shown.len() < count {
            mygs_library::log::line("native", "desktop notification failed");
        }
        return Ok(json!({"shown": shown}));
    }
    if WINDOW_ACTIONS.contains(&operation) {
        return Err(json!("Not available in this app yet"));
    }
    let request = diagnostics::RequestFacts::from_request(operation, Some(&payload));
    let view = app::AppView {
        ready: true,
        tray: operation == "app.diagnostics.preview" && tray_visible(),
    };
    let mut typed = None;
    let result = match app::app_call(operation, Some(payload.clone()), view).await {
        Some(result) => result,
        None if matches!(operation, "app.pick-file" | "app.diagnostics.export") => {
            let export = operation == "app.diagnostics.export";
            tokio::task::spawn_blocking(move || choose(&payload, export, file_chooser::pick))
                .await
                .unwrap_or_else(|error| {
                    mygs_library::log::line(
                        "native",
                        &format!("file chooser task failed: {error}"),
                    );
                    Err(if export {
                        "diagnostics_export_failed"
                    } else {
                        "file_picker_unavailable"
                    }
                    .into())
                })
        }
        // The sign-in window is a helper process (`sign_in_helper.rs`), as `mygs_call` opens it.
        // The helper's failure code rides along so the dialog can act on it (no browser).
        None if operation == "store.web-sign-in.start" => {
            bridge::start_web_sign_in(payload).await.map_err(|error| {
                let code = error.root_cause().to_string();
                let message = error.to_string();
                if mygs_bridge::sign_in_helper::Failure::from_code(&code).code() == code {
                    typed = Some(serde_json::json!({"message": message, "code": code}));
                }
                message
            })
        }
        None => bridge::dispatch_typed(operation.to_owned(), payload)
            .await
            .map_err(|error| match error {
                Value::String(message) => message,
                error => {
                    let message = error["message"].as_str().unwrap_or_default().to_owned();
                    typed = Some(error);
                    message
                }
            }),
    };
    diagnostics::record_result(operation, &request, &result);
    result.map_err(|message| typed.unwrap_or(Value::String(message)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unknown_and_window_actions_are_refused_without_reaching_the_host() {
        assert_eq!(
            call("no.such.action", json!({})).await,
            Err(json!("Unknown MyGS action"))
        );
        assert!(call("window.show", json!({})).await.is_err());
    }

    #[tokio::test]
    async fn diagnostics_reports_the_supplied_tray_state() {
        for visible in [false, true] {
            let preview = call_with_tray("app.diagnostics.preview", json!({}), || visible)
                .await
                .unwrap();
            let report: Value = serde_json::from_str(preview["json"].as_str().unwrap()).unwrap();
            assert_eq!(report["trayAvailable"], json!(visible));
            assert_eq!(report["appVersion"], json!("unknown"));
        }
    }

    #[tokio::test]
    async fn pick_file_and_export_are_no_longer_refused() {
        for op in ["app.pick-file", "app.diagnostics.export"] {
            assert!(ACTIONS.contains(&op) && !WINDOW_ACTIONS.contains(&op));
        }
        for (mode, expected) in [
            (
                "open",
                Pick::Open {
                    extensions: vec!["iso".into()],
                    all_files: "Every file".into(),
                },
            ),
            ("folder", Pick::Folder),
            (
                "save",
                Pick::Save {
                    name: "mygs-configuration.json",
                    json: true,
                },
            ),
        ] {
            let payload = json!({"mode": mode, "extensions": ["iso"], "allFiles": "Every file"});
            let value = choose(&payload, false, |kind, _| {
                assert_eq!(kind, expected);
                Ok(Some("/chosen".into()))
            })
            .unwrap();
            assert_eq!(value, json!({"path":"/chosen"}));
        }
        assert_eq!(
            choose(&json!({}), false, |_, _| Ok(None)).unwrap(),
            json!({"path":null})
        );
        assert_eq!(
            call("app.diagnostics.export", json!({})).await,
            Err(json!("diagnostics_preview_expired"))
        );
    }

    #[test]
    fn window_actions_are_real_actions() {
        for action in WINDOW_ACTIONS {
            assert!(ACTIONS.contains(action), "{action}");
        }
    }
}
