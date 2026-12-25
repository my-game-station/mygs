//! Use the portal appearance preference, with the GTK setting for older portals.
use iced::futures::{SinkExt, Stream};
use std::time::Duration;

fn preference(output: &[u8]) -> Option<bool> {
    match std::str::from_utf8(output).ok()?.trim() {
        "false" => Some(true),
        "true" => Some(false),
        _ => None,
    }
}

pub(super) fn preferences() -> impl Stream<Item = bool> {
    iced::stream::channel(1, async |mut sender| {
        let mut previous = None;
        let mut timer = tokio::time::interval(Duration::from_secs(2));
        loop {
            timer.tick().await;
            let portal = tokio::time::timeout(
                Duration::from_secs(1),
                mygs_bridge::desktop_appearance::reduced_motion(),
            )
            .await
            .ok()
            .flatten();
            let preference = match portal {
                Some(value) => Some(value),
                None => gtk_preference().await,
            };
            if let Some(reduced) = preference
                && previous != Some(reduced)
            {
                previous = Some(reduced);
                if sender.send(reduced).await.is_err() {
                    break;
                }
            }
        }
    })
}

async fn gtk_preference() -> Option<bool> {
    let mut command = tokio::process::Command::new("gsettings");
    command
        .args(["get", "org.gnome.desktop.interface", "enable-animations"])
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(1), command.output())
        .await
        .ok()?
        .ok()?;
    output
        .status
        .success()
        .then(|| preference(&output.stdout))
        .flatten()
}

#[test]
fn desktop_motion_is_reduced_only_when_animations_are_disabled() {
    assert_eq!(preference(b"false\n"), Some(true));
    assert_eq!(preference(b"true\n"), Some(false));
    assert_eq!(preference(b""), None);
    let mut app = super::App::default();
    assert!(!app.reduced_motion());
    app.system_reduced_motion = true;
    assert!(app.reduced_motion());
    app.system_reduced_motion = false;
    app.settings["reducedMotion"] = serde_json::json!(true);
    assert!(app.reduced_motion());
}
