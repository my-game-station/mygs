//! `play.screenshot`, only on `control.sock` (this host's own app). Every app reads and changes
//! the play record through `/mygs/v1/play` (`host_library/play_record.rs`).
//!
//! It asks the Gamescope session the game runs in for a picture of the game
//! alone (`gamescopectl screenshot <path> 1`, base plane only). `gamescopectl` is the one
//! staged beside the bundled compositor, never one from PATH, and the session is read from a
//! process under the game's guardian. Games outside MyGS's compositor and hosts without the
//! bundled tool return `unsupported`. The apps call this operation for screenshots.
use super::{Shared, blocking};
use crate::host_library::play_record::Screenshot;
use crate::streamscope::{control_tool, gamescope_display};
use mygs_store_contract::{ErrorCategory, StoreError, codes};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// How long Gamescope gets to write the picture.
const SHOT_WAIT: Duration = Duration::from_secs(5);

fn refuse(category: ErrorCategory, code: &str, message: &str) -> Value {
    super::errors::failure(&StoreError::new(category, code, message).into())
}

fn invalid() -> Value {
    refuse(
        ErrorCategory::Internal,
        codes::INVALID_REQUEST,
        "This request is not valid.",
    )
}

fn game_of(request: &Map<String, Value>) -> Option<String> {
    let game = request.get("game")?.as_str()?;
    (game.len() == 64 && game.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then(|| game.to_owned())
}

fn answer(reply: anyhow::Result<Value>) -> Value {
    match reply {
        Ok(mut value) => {
            value["ok"] = json!(true);
            value
        }
        Err(error) => super::errors::failure(&error),
    }
}

pub async fn handle(shared: &Arc<Shared>, kind: &str, request: &Map<String, Value>) -> Value {
    match kind {
        "play.screenshot" => {
            let Some(game) = game_of(request) else {
                return invalid();
            };
            answer(screenshot(shared, game).await)
        }
        _ => json!({"ok": false, "error": "unknown-request"}),
    }
}

async fn screenshot(shared: &Arc<Shared>, game: String) -> anyhow::Result<Value> {
    if shared.running_game().as_deref() != Some(game.as_str()) {
        return Err(StoreError::new(
            ErrorCategory::Conflict,
            codes::NOT_PLAYING,
            "The game is not running.",
        )
        .into());
    }
    let unsupported = || -> anyhow::Error {
        StoreError::new(
            ErrorCategory::Unsupported,
            codes::UNSUPPORTED,
            "A screenshot needs the game to run in Gamescope.",
        )
        .into()
    };
    let guardian = shared.hosting.view().native["runtime"]["compositor_pid"].as_u64();
    let Some(tool) = control_tool(crate::bootstrap::bundled_compositor()) else {
        return Err(unsupported());
    };
    let found =
        blocking(move || gamescope_display(Path::new("/proc"), guardian? as u32, None)).await;
    let Some(display) = found else {
        return Err(unsupported());
    };
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let prepared = {
        let game = game.clone();
        shared
            .library
            .with_play(move |p| -> anyhow::Result<(String, PathBuf)> {
                let id = p.new_screenshot_id(millis);
                let dir = p.screenshots().join(&game);
                for folder in [p.screenshots(), dir.clone()] {
                    use std::os::unix::fs::PermissionsExt;
                    let made = mygs_runners::create_directory_no_symlinks(&folder)?;
                    made.set_permissions(std::fs::Permissions::from_mode(0o700))?;
                }
                Ok((id.clone(), dir.join(format!("{id}.png"))))
            })
            .await
    };
    let (id, file) = prepared.ok_or_else(unsupported)??;
    let shot = take(&tool, &display, &file).await.inspect_err(|error| {
        mygs_library::log::line("host", &format!("myhost: screenshot: {error:#}"));
    });
    let Ok((width, height)) = shot else {
        let _ = std::fs::remove_file(&file);
        return Err(unsupported());
    };
    let screenshot = Screenshot {
        id: id.clone(),
        at: millis / 1000,
        width,
        height,
    };
    let kept = shared
        .library
        .with_play(move |p| p.add_screenshot(&game, screenshot))
        .await;
    kept.ok_or_else(unsupported)??;
    Ok(json!({"id": id}))
}

/// Asks the Gamescope session at `display` (`(GAMESCOPE_WAYLAND_DISPLAY, XDG_RUNTIME_DIR)`)
/// for the game's picture at `file`, and waits until it is written.
async fn take(
    tool: &Path,
    display: &(String, Option<String>),
    file: &Path,
) -> anyhow::Result<(u32, u32)> {
    let mut command = crate::streamscope::command(tool, display);
    command.arg("screenshot").arg(file).arg("1");
    let status = tokio::time::timeout(SHOT_WAIT, command.status()).await??;
    anyhow::ensure!(status.success(), "gamescopectl failed: {status}");
    let deadline = tokio::time::Instant::now() + SHOT_WAIT;
    let mut last = None;
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        // Gamescope writes the file on its own thread; a size that holds is a finished file.
        let now = std::fs::metadata(file)
            .ok()
            .map(|m| m.len())
            .filter(|len| *len > 0);
        if now.is_some() && now == last {
            let head = std::fs::read(file)?;
            return crate::host_library::files::image_size(&head)
                .filter(|_| head.starts_with(b"\x89PNG"))
                .ok_or_else(|| anyhow::anyhow!("not a PNG"));
        }
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "no picture written");
        last = now;
    }
}
